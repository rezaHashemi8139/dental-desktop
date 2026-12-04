//! Suppliers of the clinic: sellers of medical materials and outside collaborators
//! such as labs, each a person, a company or a workshop. Only their own details
//! (name, phones, address, city) are kept here and synced (sync.rs): the server
//! shares them with every clinic that uses the same supplier, so a clinic can find
//! one another clinic already added (SupplierService in
//! dental-server/proto/dental/v1/supplier.proto) instead of typing it again.
//! The clinic's notes on a supplier, invoices and payments to suppliers stay local (invoices.rs).
//!
//! A supplier has the same id here as on the server. Deleting one, only while it has
//! no invoices, removes it from the clinic (on all its computers): it is hidden here
//! (`archived_at`) and sent with deleted_at, and the server and other clinics keep
//! it. Adding it again shows it again and links the clinic to it again.
//!
//! The server keeps suppliers unique: two are the same when they have the same
//! mobile, the same landline, or the same name (compared as `name_key`) in the same
//! city while one of them has no phone. The same rules are checked here first, and
//! a supplier the server refuses as a duplicate keeps the id of the one it matches
//! (`existing_id`) until the user changes it or uses that one instead (`use_existing`).

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::localdb::{SYNC_CHANGED, SYNC_NEW, SYNC_REJECTED, SYNC_SYNCED};
use crate::message::Message;
use crate::patients::contains_pattern;
use crate::person::latin_digits;
use crate::setup::{City, Province};
use crate::{proto, secure};

pub const KIND_INDIVIDUAL: &str = "individual";
pub const KIND_COMPANY: &str = "company";
pub const KIND_WORKSHOP: &str = "workshop";
/// What a supplier is (SUPPLIER_KINDS in src/lib/suppliers.ts).
pub const KINDS: &[&str] = &[KIND_INDIVIDUAL, KIND_COMPANY, KIND_WORKSHOP];

/// Suppliers per page of the list.
const PAGE_SIZE: i64 = 20;

/// The server's limits (Supplier in supplier.proto).
const MAX_NAME_CHARS: usize = 200;
const MAX_ADDRESS_CHARS: usize = 500;
const MAX_NOTES_CHARS: usize = 1000;
/// The server refuses searches shorter than this (SearchSuppliersRequest.query).
pub const MIN_SEARCH_CHARS: usize = 3;
const MAX_SEARCH_CHARS: usize = 100;

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err("suppliers.errors.notFound"))
}

// ---------------------------------------------------------------------------
// Normalizing

/// The name as the server compares it (supplierNameKey in dental-server's
/// internal/service/supplier.go, rune by rune): Arabic yeh and kaf as Persian ones,
/// no zero-width non-joiners or tatweels, ASCII digits, lower case, one space
/// between words.
pub fn name_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    let mut space = false;
    for c in name.chars() {
        let c = match c {
            '\u{064A}' => '\u{06CC}',
            '\u{0643}' => '\u{06A9}',
            '\u{200C}' | '\u{0640}' => continue,
            '۰'..='۹' | '٠'..='٩' => latin_digits(&c.to_string()).chars().next().unwrap_or(c),
            c if c.is_whitespace() => {
                space = true;
                continue;
            }
            c => c.to_lowercase().next().unwrap_or(c),
        };
        if space && !key.is_empty() {
            key.push(' ');
        }
        space = false;
        key.push(c);
    }
    key
}

/// Digits of a typed phone number: Persian digits as Latin ones, without spaces,
/// dashes or parentheses, and "+98" or "0098" before it as "0".
fn phone_digits(phone: &str) -> String {
    let digits: String = latin_digits(phone).chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '(' | ')')).collect();
    match digits.strip_prefix("+98").or_else(|| digits.strip_prefix("0098")) {
        Some(rest) => format!("0{rest}"),
        None => digits,
    }
}

/// An Iranian mobile as the server stores it ("09" and 9 digits), or "" for none.
/// Also takes "98912...", "912..." and the forms of `phone_digits`.
pub fn normalize_mobile(mobile: &str) -> Result<String, Message> {
    let digits = phone_digits(mobile);
    let digits = match digits.len() {
        12 if digits.starts_with("989") => format!("0{}", &digits[2..]),
        10 if digits.starts_with('9') => format!("0{digits}"),
        _ => digits,
    };
    let valid = digits.is_empty()
        || (digits.len() == 11 && digits.starts_with("09") && digits.chars().all(|c| c.is_ascii_digit()));
    if valid {
        Ok(digits)
    } else {
        Err(err("suppliers.errors.invalidMobile"))
    }
}

/// An Iranian landline with its area code as the server stores it (11 digits,
/// starting with "0" but not "09"), or "" for none.
pub fn normalize_landline(landline: &str) -> Result<String, Message> {
    let digits = phone_digits(landline);
    let valid = digits.is_empty()
        || (digits.len() == 11
            && digits.starts_with('0')
            && matches!(digits.as_bytes()[1], b'1'..=b'8')
            && digits.chars().all(|c| c.is_ascii_digit()));
    if valid {
        Ok(digits)
    } else {
        Err(err("suppliers.errors.invalidLandline"))
    }
}

// ---------------------------------------------------------------------------
// Cities

/// Keeps the server's provinces and cities (InstallationService.ListCities) for
/// picking a supplier's city offline, replacing what was kept.
pub fn store_cities(db: &Connection, provinces: &[Province]) -> Result<(), Message> {
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute("DELETE FROM cities", []).map_err(internal)?;
    {
        let mut insert = tx
            .prepare("INSERT INTO cities (id, name, province_id, province_name) VALUES (?1, ?2, ?3, ?4)")
            .map_err(internal)?;
        for province in provinces {
            for city in &province.cities {
                insert.execute(params![city.id, city.name, province.id, province.name]).map_err(internal)?;
            }
        }
    }
    tx.commit().map_err(internal)
}

/// The provinces and cities kept by `store_cities`, by ID; empty if never fetched.
pub fn cached_cities(db: &Connection) -> Result<Vec<Province>, Message> {
    let mut statement =
        db.prepare("SELECT province_id, province_name, id, name FROM cities ORDER BY province_id, id").map_err(internal)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?, City { id: row.get(2)?, name: row.get(3)? })))
        .map_err(internal)?;
    let mut provinces: Vec<Province> = Vec::new();
    for row in rows {
        let (id, name, city) = row.map_err(internal)?;
        match provinces.last_mut() {
            Some(province) if province.id == id => province.cities.push(city),
            _ => provinces.push(Province { id, name, cities: vec![city] }),
        }
    }
    Ok(provinces)
}

// ---------------------------------------------------------------------------
// Suppliers

/// A supplier's details as typed in its form, or as found on the server.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplierInput {
    /// One of KINDS.
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub mobile: String,
    #[serde(default)]
    pub landline: String,
    #[serde(default)]
    pub address: String,
    /// A city from `cached_cities`; 0 for none.
    #[serde(default)]
    pub city_id: u32,
    /// The clinic's own notes: kept here, never sent to the server.
    #[serde(default)]
    pub notes: String,
}

/// The details as the server takes them.
struct Details {
    kind: String,
    name: String,
    mobile: String,
    landline: String,
    address: String,
    city_id: u32,
}

/// A supplier as stored, sent to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Supplier {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub mobile: String,
    pub landline: String,
    pub address: String,
    pub city_id: u32,
    /// From the kept cities; empty if unknown.
    pub city_name: String,
    pub province_name: String,
    /// The clinic's own notes (see SupplierInput).
    pub notes: String,
    /// localdb::SYNC_*.
    pub sync_state: String,
    /// Why the server refused it; None unless sync_state is "rejected".
    pub rejection: Option<Message>,
    /// The supplier the server says it duplicates (hex), if that is why.
    pub existing_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLUMNS: &str = "s.id, s.kind, s.name, s.mobile, s.landline, s.address, s.city_id, coalesce(c.name, ''),
    coalesce(c.province_name, ''), s.sync_state, s.rejected_reason, s.existing_id,
    s.created_at, s.updated_at, s.notes";
const FROM: &str = "suppliers s LEFT JOIN cities c ON c.id = s.city_id";

/// The message for a RejectedRecord.reason of a supplier.
fn rejection_message(reason: &str) -> Message {
    match reason {
        "supplier_mobile_taken" => err("suppliers.rejected.mobileTaken"),
        "supplier_landline_taken" => err("suppliers.rejected.landlineTaken"),
        "supplier_name_taken" => err("suppliers.rejected.nameTaken"),
        "unknown_city" => err("suppliers.errors.unknownCity"),
        "invalid_supplier_name" => err("suppliers.errors.invalidName"),
        other => Message::error("errors.unknown", other),
    }
}

fn from_row(row: &Row) -> rusqlite::Result<Supplier> {
    let sync_state: String = row.get(9)?;
    let reason: String = row.get(10)?;
    Ok(Supplier {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        kind: row.get(1)?,
        name: row.get(2)?,
        mobile: row.get(3)?,
        landline: row.get(4)?,
        address: row.get(5)?,
        city_id: row.get(6)?,
        city_name: row.get(7)?,
        province_name: row.get(8)?,
        rejection: (sync_state == SYNC_REJECTED).then(|| rejection_message(&reason)),
        sync_state,
        existing_id: row.get::<_, Option<Vec<u8>>>(11)?.map(hex::encode),
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        notes: row.get(14)?,
    })
}

pub fn get(db: &Connection, id: &str) -> Result<Supplier, Message> {
    find(db, &parse_id(id)?)?.ok_or_else(|| err("suppliers.errors.notFound"))
}

fn find(db: &Connection, id: &[u8]) -> Result<Option<Supplier>, Message> {
    db.query_row(&format!("SELECT {COLUMNS} FROM {FROM} WHERE s.id = ?1"), [id], from_row).optional().map_err(internal)
}

/// The clinic's suppliers (not deleted) whose name, mobile or landline contains `query`.
const MATCHING: &str = "s.archived_at IS NULL
    AND (?1 = '%%' OR s.name LIKE ?1 ESCAPE '\\'
         OR (?2 <> '%%' AND (s.mobile LIKE ?2 ESCAPE '\\' OR s.landline LIKE ?2 ESCAPE '\\')))";

/// `query`'s patterns for MATCHING: as typed, and as phone digits.
fn patterns(query: &str) -> (String, String) {
    let query = query.trim();
    (contains_pattern(query), contains_pattern(&phone_digits(query)))
}

/// `limit` (-1 for all) of the suppliers matching `query` (all if empty) from `offset`, by name.
fn select(db: &Connection, query: &str, limit: i64, offset: i64) -> Result<Vec<Supplier>, Message> {
    let (text, digits) = patterns(query);
    let mut statement = db
        .prepare(&format!("SELECT {COLUMNS} FROM {FROM} WHERE {MATCHING} ORDER BY s.name, s.id LIMIT ?3 OFFSET ?4"))
        .map_err(internal)?;
    let rows = statement.query_map(params![text, digits, limit, offset], from_row).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Every supplier of the clinic matching `query`, by name, e.g. to pick one.
pub fn list(db: &Connection, query: &str) -> Result<Vec<Supplier>, Message> {
    select(db, query, -1, 0)
}

/// One page of the supplier list, with how many match in all.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplierPage {
    pub suppliers: Vec<Supplier>,
    pub total: i64,
    pub page_size: i64,
}

/// Page `page` (from 1) of the suppliers matching `query`, by name.
pub fn page(db: &Connection, query: &str, page: u32) -> Result<SupplierPage, Message> {
    let (text, digits) = patterns(query);
    let total = db
        .query_row(&format!("SELECT count(*) FROM {FROM} WHERE {MATCHING}"), params![text, digits], |row| row.get(0))
        .map_err(internal)?;
    let offset = (i64::from(page.max(1)) - 1) * PAGE_SIZE;
    Ok(SupplierPage { suppliers: select(db, query, PAGE_SIZE, offset)?, total, page_size: PAGE_SIZE })
}

/// Checks and normalizes typed details: trimmed, one line for the name, phones in the server's forms.
fn check(db: &Connection, input: &SupplierInput) -> Result<Details, Message> {
    let kind = input.kind.trim();
    if !KINDS.contains(&kind) {
        return Err(err("suppliers.errors.invalidKind"));
    }
    let name = input.name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name_key(&name).is_empty() {
        return Err(err("suppliers.errors.invalidName"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_NAME_CHARS));
    }
    let address = input.address.trim();
    if address.chars().count() > MAX_ADDRESS_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_ADDRESS_CHARS));
    }
    if input.city_id != 0 {
        let known: bool = db
            .query_row("SELECT EXISTS (SELECT 1 FROM cities WHERE id = ?1)", [input.city_id], |row| row.get(0))
            .map_err(internal)?;
        if !known {
            return Err(err("suppliers.errors.unknownCity"));
        }
    }
    Ok(Details {
        kind: kind.to_owned(),
        name,
        mobile: normalize_mobile(&input.mobile)?,
        landline: normalize_landline(&input.landline)?,
        address: address.to_owned(),
        city_id: input.city_id,
    })
}

/// Refuses details that would make the supplier `id` the same as another one in the
/// clinic's list, by the server's rules (see the module documentation), naming that one.
fn check_unique(db: &Connection, id: &[u8], details: &Details) -> Result<(), Message> {
    let key = name_key(&details.name);
    let mut statement = db
        .prepare("SELECT name, mobile, landline, city_id FROM suppliers WHERE id != ?1 AND archived_at IS NULL")
        .map_err(internal)?;
    let rows = statement
        .query_map([id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, u32>(3)?))
        })
        .map_err(internal)?;
    for row in rows {
        let (name, mobile, landline, city_id) = row.map_err(internal)?;
        let phoneless = (mobile.is_empty() && landline.is_empty()) || (details.mobile.is_empty() && details.landline.is_empty());
        let reason = if !details.mobile.is_empty() && mobile == details.mobile {
            "suppliers.errors.mobileTaken"
        } else if !details.landline.is_empty() && landline == details.landline {
            "suppliers.errors.landlineTaken"
        } else if phoneless && city_id == details.city_id && name_key(&name) == key {
            "suppliers.errors.nameTaken"
        } else {
            continue;
        };
        return Err(err(reason).with("name", name));
    }
    Ok(())
}

/// Adds a supplier (no `id`) to the clinic's list, or changes one, to be sent to
/// the server. A change clears a refusal: the server judges it again.
pub fn save(db: &Connection, id: Option<&str>, input: &SupplierInput, now: i64) -> Result<Supplier, Message> {
    let details = check(db, input)?;
    let notes = input.notes.trim();
    if notes.chars().count() > MAX_NOTES_CHARS {
        return Err(err("patients.errors.tooLong").with("max", MAX_NOTES_CHARS));
    }
    let (target, state) = match id {
        None => (*secure::random_bytes::<16>(), SYNC_NEW),
        Some(hex_id) => {
            let target = parse_id(hex_id)?;
            let existing = find(db, &target)?.ok_or_else(|| err("suppliers.errors.notFound"))?;
            // Never stored by the server (new, or refused), or a change of what it has.
            (target, if on_server(&existing.sync_state) { SYNC_CHANGED } else { SYNC_NEW })
        }
    };
    check_unique(db, &target, &details)?;
    db.execute(
        "INSERT INTO suppliers (id, kind, name, mobile, landline, address, city_id, created_at, updated_at, sync_state, notes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10)
         ON CONFLICT (id) DO UPDATE SET kind = ?2, name = ?3, mobile = ?4, landline = ?5, address = ?6, city_id = ?7,
            updated_at = ?8, sync_state = ?9, rejected_reason = '', existing_id = NULL, notes = ?10",
        params![target, details.kind, details.name, details.mobile, details.landline, details.address, details.city_id, now, state, notes],
    )
    .map_err(internal)?;
    find(db, &target)?.ok_or_else(|| internal("saved supplier not found"))
}

/// Whether the server stores the supplier with this sync_state.
fn on_server(sync_state: &str) -> bool {
    matches!(sync_state, SYNC_SYNCED | SYNC_CHANGED)
}

/// Deletes a supplier from the clinic's list, refused while an invoice is in its
/// name. One the server stores is hidden and waits to be sent as deleted (see the
/// module documentation); one it never stored is removed.
pub fn delete(db: &Connection, id: &str, now: i64) -> Result<(), Message> {
    let target = parse_id(id)?;
    let state: String = db
        .query_row("SELECT sync_state FROM suppliers WHERE id = ?1 AND archived_at IS NULL", [target], |row| row.get(0))
        .optional()
        .map_err(internal)?
        .ok_or_else(|| err("suppliers.errors.notFound"))?;
    let invoices: i64 = db
        .query_row("SELECT count(*) FROM invoices WHERE supplier_id = ?1", [target], |row| row.get(0))
        .map_err(internal)?;
    if invoices > 0 {
        return Err(err("suppliers.errors.hasInvoices").with("count", invoices));
    }
    if on_server(&state) {
        db.execute(
            &format!("UPDATE suppliers SET archived_at = ?2, updated_at = ?2, sync_state = '{SYNC_CHANGED}' WHERE id = ?1"),
            params![target, now],
        )
    } else {
        db.execute("DELETE FROM suppliers WHERE id = ?1", [target])
    }
    .map_err(internal)?;
    Ok(())
}

/// Whether `id` is in the clinic's list (not deleted).
pub fn listed(db: &Connection, id: &[u8]) -> Result<bool, Message> {
    db.query_row("SELECT 1 FROM suppliers WHERE id = ?1 AND archived_at IS NULL", [id], |_| Ok(()))
        .optional()
        .map(|row| row.is_some())
        .map_err(internal)
}

/// Shows again a deleted supplier that is added again; the next push links the clinic to it again.
fn unhide(db: &Connection, id: &[u8], now: i64) -> Result<(), Message> {
    db.execute(
        &format!("UPDATE suppliers SET archived_at = NULL, updated_at = ?2, sync_state = '{SYNC_CHANGED}' WHERE id = ?1"),
        params![id, now],
    )
    .map_err(internal)?;
    Ok(())
}

/// Another computer of the clinic deleted supplier `id` (a pulled tombstone, sync.rs):
/// hidden here too, unless an invoice here is in its name, which keeps it and links
/// the clinic to it again. A change here not sent yet is left as it is.
pub fn unlinked(db: &Connection, id: &[u8], now: i64) -> rusqlite::Result<()> {
    let has_invoices: bool =
        db.query_row("SELECT EXISTS (SELECT 1 FROM invoices WHERE supplier_id = ?1)", [id], |row| row.get(0))?;
    let change = if has_invoices { format!("updated_at = ?2, sync_state = '{SYNC_CHANGED}'") } else { "archived_at = ?2".to_owned() };
    db.execute(
        &format!("UPDATE suppliers SET {change} WHERE id = ?1 AND archived_at IS NULL AND sync_state = '{SYNC_SYNCED}'"),
        params![id, now],
    )?;
    Ok(())
}

/// A supplier found on the server, as the frontend sends it back to add it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundInput {
    /// Its server id (hex).
    pub id: String,
    #[serde(flatten)]
    pub details: SupplierInput,
    /// Its updated_at on the server, unix milliseconds.
    pub updated_at: i64,
}

/// Adds a supplier found on the server (`search`) to the clinic's list, or shows
/// again one deleted from it. The next push links the clinic to a new one without
/// changing it; the pull after that brings the server's details.
pub fn add_found(db: &Connection, found: &FoundInput, now: i64) -> Result<Supplier, Message> {
    let id = parse_id(&found.id)?;
    if listed(db, &id)? {
        return Err(err("suppliers.errors.alreadyAdded"));
    }
    if find(db, &id)?.is_some() {
        unhide(db, &id, now)?;
    } else {
        insert_found(db, &id, found, now)?;
    }
    find(db, &id)?.ok_or_else(|| internal("added supplier not found"))
}

fn insert_found(db: &Connection, id: &[u8; 16], found: &FoundInput, now: i64) -> Result<(), Message> {
    let details = check(db, &found.details)?;
    check_unique(db, id, &details)?;
    db.execute(
        "INSERT INTO suppliers (id, kind, name, mobile, landline, address, city_id, created_at, updated_at, sync_state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![id, details.kind, details.name, details.mobile, details.landline, details.address, details.city_id, now, found.updated_at, SYNC_NEW],
    )
    .map_err(internal)?;
    Ok(())
}

/// The supplier `id` was refused as a duplicate of `existing` (found on the server
/// by `existing_query`): uses that one instead. Its invoices, and its notes if that one has
/// none, move to it, and it leaves the list. If `existing` is already here, it is only shown again if deleted.
pub fn use_existing(db: &Connection, id: &str, existing: &FoundInput, now: i64) -> Result<Supplier, Message> {
    let local = get(db, id)?;
    let existing_id = parse_id(&existing.id)?;
    if local.existing_id.as_deref() != Some(hex::encode(existing_id).as_str()) {
        return Err(err("suppliers.errors.notFound"));
    }
    let local_id = parse_id(id)?;
    let tx = db.unchecked_transaction().map_err(internal)?;
    // The local one goes first, so it does not count as a duplicate of the one replacing it.
    tx.execute("DELETE FROM suppliers WHERE id = ?1", [local_id]).map_err(internal)?;
    if find(&tx, &existing_id)?.is_some() {
        unhide(&tx, &existing_id, now)?;
    } else {
        insert_found(&tx, &existing_id, existing, now)?;
    }
    tx.execute("UPDATE invoices SET supplier_id = ?2 WHERE supplier_id = ?1", params![local_id, existing_id]).map_err(internal)?;
    tx.execute("UPDATE suppliers SET notes = ?2 WHERE id = ?1 AND notes = ''", params![existing_id, local.notes]).map_err(internal)?;
    let saved = find(&tx, &existing_id)?.ok_or_else(|| internal("existing supplier not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// What to search the server for to find the supplier that `id` was refused as a
/// duplicate of: its mobile, landline or name, by the reason. With that supplier's id (hex).
pub fn existing_query(db: &Connection, id: &str) -> Result<(String, String), Message> {
    let target = parse_id(id)?;
    let row: Option<(String, String, String, String, Option<Vec<u8>>)> = db
        .query_row("SELECT rejected_reason, mobile, landline, name, existing_id FROM suppliers WHERE id = ?1", [target], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .optional()
        .map_err(internal)?;
    let Some((reason, mobile, landline, name, Some(existing))) = row else {
        return Err(err("suppliers.errors.notFound"));
    };
    let query = match reason.as_str() {
        "supplier_mobile_taken" => mobile,
        "supplier_landline_taken" => landline,
        _ => name,
    };
    Ok((query, hex::encode(existing)))
}

/// Records the server's refusal of a pushed supplier (sync.rs), with the supplier
/// it duplicates, if that is why.
pub fn rejected(db: &Connection, id: &[u8], reason: &str, existing_id: &[u8]) -> rusqlite::Result<()> {
    let existing = (existing_id.len() == 16).then_some(existing_id);
    db.execute(
        "UPDATE suppliers SET rejected_reason = ?2, existing_id = ?3 WHERE id = ?1 AND sync_state = ?4",
        params![id, reason, existing, SYNC_REJECTED],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Searching the server

/// A supplier found on the server that is not in the clinic's list yet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundSupplier {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub mobile: String,
    pub landline: String,
    pub address: String,
    pub city_id: u32,
    pub city_name: String,
    pub province_name: String,
    /// In the clinic's city, or province.
    pub same_city: bool,
    pub same_province: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundPage {
    pub suppliers: Vec<FoundSupplier>,
    pub has_more: bool,
}

/// The supplier `id` (hex) if it is here, even deleted, as `found_from_proto` gives found ones.
pub fn local_found(db: &Connection, id: &str) -> Result<Option<FoundSupplier>, Message> {
    Ok(find(db, &parse_id(id)?)?.map(|supplier| FoundSupplier {
        id: supplier.id,
        kind: supplier.kind,
        name: supplier.name,
        mobile: supplier.mobile,
        landline: supplier.landline,
        address: supplier.address,
        city_id: supplier.city_id,
        city_name: supplier.city_name,
        province_name: supplier.province_name,
        same_city: false,
        same_province: false,
        updated_at: supplier.updated_at,
    }))
}

/// The request for page `page` (from 1) of a search for `query`.
pub fn search_request(query: &str, page: u32) -> Result<proto::SearchSuppliersRequest, Message> {
    let query = query.trim();
    let length = query.chars().count();
    if !(MIN_SEARCH_CHARS..=MAX_SEARCH_CHARS).contains(&length) {
        return Err(err("suppliers.errors.shortSearch").with("min", MIN_SEARCH_CHARS));
    }
    Ok(proto::SearchSuppliersRequest { query: query.to_owned(), page: page.max(1), page_size: 0 })
}

pub fn kind_from_proto(kind: i32) -> Option<&'static str> {
    match proto::SupplierKind::try_from(kind) {
        Ok(proto::SupplierKind::Individual) => Some(KIND_INDIVIDUAL),
        Ok(proto::SupplierKind::Company) => Some(KIND_COMPANY),
        Ok(proto::SupplierKind::Workshop) => Some(KIND_WORKSHOP),
        _ => None,
    }
}

pub fn kind_to_proto(kind: &str) -> proto::SupplierKind {
    match kind {
        KIND_INDIVIDUAL => proto::SupplierKind::Individual,
        KIND_COMPANY => proto::SupplierKind::Company,
        KIND_WORKSHOP => proto::SupplierKind::Workshop,
        _ => proto::SupplierKind::Unspecified,
    }
}

/// The suppliers of a search response, without those already in the clinic's list
/// (e.g. added offline and not sent yet), with their cities' names.
pub fn found_from_proto(db: &Connection, response: proto::SearchSuppliersResponse) -> Result<FoundPage, Message> {
    let mut place = db.prepare_cached("SELECT name, province_name FROM cities WHERE id = ?1").map_err(internal)?;
    let mut suppliers = Vec::new();
    for result in response.results {
        let Some(supplier) = result.supplier else { continue };
        let Some(kind) = kind_from_proto(supplier.kind) else { continue };
        if listed(db, &supplier.id)? {
            continue;
        }
        let (city_name, province_name) = place
            .query_row([supplier.city_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(internal)?
            .unwrap_or_default();
        suppliers.push(FoundSupplier {
            id: hex::encode(&supplier.id),
            kind: kind.to_owned(),
            name: supplier.name,
            mobile: supplier.mobile,
            landline: supplier.landline,
            address: supplier.address,
            city_id: supplier.city_id,
            city_name,
            province_name,
            same_city: result.same_city,
            same_province: result.same_province,
            updated_at: supplier.updated_at.map(|t| t.seconds * 1000 + i64::from(t.nanos) / 1_000_000).unwrap_or(0),
        });
    }
    Ok(FoundPage { suppliers, has_more: response.has_more })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-suppliers-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[6u8; 32]).unwrap();
        let province = |id: u32, name: &str, cities: &[(u32, &str)]| Province {
            id,
            name: name.into(),
            cities: cities.iter().map(|(id, name)| City { id: *id, name: (*name).into() }).collect(),
        };
        store_cities(&db, &[province(1, "Tehran", &[(10, "Tehran"), (11, "Rey")]), province(4, "Isfahan", &[(40, "Isfahan")])]).unwrap();
        db
    }

    fn input(name: &str, mobile: &str, landline: &str, city_id: u32) -> SupplierInput {
        SupplierInput {
            kind: KIND_WORKSHOP.into(),
            name: name.into(),
            mobile: mobile.into(),
            landline: landline.into(),
            address: String::new(),
            city_id,
            notes: String::new(),
        }
    }

    /// The server's test vectors (TestSupplierNameKey).
    #[test]
    fn name_key_matches_the_server() {
        for (name, key) in [
            ("لابراتوار  \t نوين", "لابراتوار نوین"),
            ("لابراتــوار نوین", "لابراتوار نوین"),
            ("دندان\u{200C}سازی پارسا", "دندانسازی پارسا"),
            ("كيميا Dental", "کیمیا dental"),
            ("لابراتوار ۱۲۳ و ٤٥٦", "لابراتوار 123 و 456"),
            ("  Lab  ", "lab"),
            ("ـ", ""),
        ] {
            assert_eq!(name_key(name), key, "{name}");
        }
    }

    #[test]
    fn phones_take_the_server_forms() {
        for typed in ["09121234567", "۰۹۱۲ ۱۲۳ ۴۵۶۷", "+98 912 123-4567", "00989121234567", "989121234567", "9121234567"] {
            assert_eq!(normalize_mobile(typed).unwrap(), "09121234567", "{typed}");
        }
        assert_eq!(normalize_mobile(" ").unwrap(), "");
        for typed in ["0912123456", "02188001122", "0912123456789"] {
            assert_eq!(normalize_mobile(typed).unwrap_err().key, "suppliers.errors.invalidMobile", "{typed}");
        }
        assert_eq!(normalize_landline("(021) 8800-1122").unwrap(), "02188001122");
        assert_eq!(normalize_landline("+98 21 88001122").unwrap(), "02188001122");
        for typed in ["88001122", "09121234567", "00188001122"] {
            assert_eq!(normalize_landline(typed).unwrap_err().key, "suppliers.errors.invalidLandline", "{typed}");
        }
    }

    #[test]
    fn saves_lists_and_deletes() {
        let db = database("save");
        let saved = save(&db, None, &input("  Lab   Pars ", "+989121234567", "", 11), 1).unwrap();
        assert_eq!((saved.name.as_str(), saved.mobile.as_str()), ("Lab Pars", "09121234567"));
        assert_eq!((saved.city_name.as_str(), saved.province_name.as_str(), saved.sync_state.as_str()), ("Rey", "Tehran", SYNC_NEW));
        assert_eq!(list(&db, "pars").unwrap().len(), 1);
        assert_eq!(list(&db, "0912 123").unwrap().len(), 1, "phones match as digits");
        assert!(list(&db, "other").unwrap().is_empty());

        // A change of a supplier the server has waits to be sent again.
        db.execute("UPDATE suppliers SET sync_state = 'synced'", []).unwrap();
        let noted = SupplierInput { notes: "  Delivers on Tuesdays ".into(), ..input("Lab Pars", "09121234567", "02188001122", 11) };
        let changed = save(&db, Some(&saved.id), &noted, 2).unwrap();
        assert_eq!((changed.sync_state.as_str(), changed.notes.as_str()), (SYNC_CHANGED, "Delivers on Tuesdays"));

        for name in ["Lab A", "Lab B"] {
            save(&db, None, &input(name, "", "", 11), 3).unwrap();
        }
        let first = page(&db, "lab", 1).unwrap();
        assert_eq!((first.total, first.suppliers[0].name.as_str()), (3, "Lab A"));
        assert!(page(&db, "lab", 2).unwrap().suppliers.is_empty());

        // Deleted only without invoices, and then hidden from the list.
        db.execute(
            "INSERT INTO invoices (id, number, section, supplier_id, issued_at, recorded_by, created_at, updated_at)
             VALUES (x'01', 1, 'supplies', ?1, 1, x'02', 1, 1)",
            [parse_id(&saved.id).unwrap()],
        )
        .unwrap();
        assert_eq!(delete(&db, &saved.id, 3).unwrap_err().key, "suppliers.errors.hasInvoices");
        db.execute("DELETE FROM invoices", []).unwrap();
        delete(&db, &saved.id, 3).unwrap();
        assert_eq!(page(&db, "", 1).unwrap().total, 2);
        assert_eq!(delete(&db, &saved.id, 4).unwrap_err().key, "suppliers.errors.notFound");
        assert_eq!(save(&db, None, &input("X", "", "", 99), 4).unwrap_err().key, "suppliers.errors.unknownCity");
        assert_eq!(save(&db, None, &input("ـــ", "", "", 0), 4).unwrap_err().key, "suppliers.errors.invalidName");
        let long_notes = SupplierInput { notes: "x".repeat(MAX_NOTES_CHARS + 1), ..input("Lab C", "", "", 11) };
        assert_eq!(save(&db, None, &long_notes, 4).unwrap_err().key, "patients.errors.tooLong");
    }

    /// The server's uniqueness rules, checked here first.
    #[test]
    fn refuses_duplicates() {
        let db = database("unique");
        save(&db, None, &input("Lab Pars", "09121234567", "", 10), 1).unwrap();
        let noor = save(&db, None, &input("Lab Noor", "", "02188001122", 10), 1).unwrap();
        save(&db, None, &input("Lab Sina", "", "", 10), 1).unwrap();

        let key = |input: SupplierInput| save(&db, None, &input, 2).unwrap_err().key;
        assert_eq!(key(input("Other", "09121234567", "", 40)), "suppliers.errors.mobileTaken");
        assert_eq!(key(input("Other", "", "02188001122", 40)), "suppliers.errors.landlineTaken");
        // A deleted one no longer counts.
        delete(&db, &noor.id, 2).unwrap();
        save(&db, None, &input("Other", "", "02188001122", 40), 2).unwrap();
        // Same name and city, and one of the two has no phone.
        assert_eq!(key(input("lab  sina", "09350000000", "", 10)), "suppliers.errors.nameTaken");
        assert_eq!(key(input("LAB PARS", "", "", 10)), "suppliers.errors.nameTaken");
        // Both with different phones: two branches. Another city: another supplier.
        save(&db, None, &input("Lab Pars", "09350000000", "", 10), 2).unwrap();
        save(&db, None, &input("Lab Sina", "", "", 40), 2).unwrap();
    }

    #[test]
    fn uses_an_existing_supplier_instead_of_a_refused_one() {
        let db = database("existing");
        let local = save(&db, None, &input("Lab Pars", "09121234567", "", 10), 1).unwrap();
        let local_id = parse_id(&local.id).unwrap();
        let existing_id = [9u8; 16];
        db.execute(
            "INSERT INTO invoices (id, number, section, supplier_id, issued_at, recorded_by, created_at, updated_at)
             VALUES (x'01', 1, 'supplies', ?1, 1, x'02', 1, 1)",
            [local_id],
        )
        .unwrap();
        db.execute("UPDATE suppliers SET sync_state = 'rejected'", []).unwrap();
        rejected(&db, &local_id, "supplier_mobile_taken", &existing_id).unwrap();

        let refused = get(&db, &local.id).unwrap();
        assert_eq!(refused.rejection.unwrap().key, "suppliers.rejected.mobileTaken");
        assert_eq!(existing_query(&db, &local.id).unwrap(), ("09121234567".to_owned(), hex::encode(existing_id)));

        let found = FoundInput { id: hex::encode(existing_id), details: input("Pars Lab", "09121234567", "", 10), updated_at: 500 };
        let other = FoundInput { id: hex::encode([8u8; 16]), ..found.clone() };
        assert_eq!(use_existing(&db, &local.id, &other, 2).unwrap_err().key, "suppliers.errors.notFound");
        let used = use_existing(&db, &local.id, &found, 2).unwrap();
        assert_eq!((used.id.as_str(), used.name.as_str(), used.sync_state.as_str()), (found.id.as_str(), "Pars Lab", SYNC_NEW));
        assert!(find(&db, &local_id).unwrap().is_none());
        let moved: Vec<u8> = db.query_row("SELECT supplier_id FROM invoices", [], |row| row.get(0)).unwrap();
        assert_eq!(moved, existing_id);
        assert_eq!(add_found(&db, &found, 3).unwrap_err().key, "suppliers.errors.alreadyAdded");
        // Deleted, then found again: shown again, and linked again on the next push.
        db.execute("DELETE FROM invoices", []).unwrap();
        db.execute("UPDATE suppliers SET sync_state = 'synced'", []).unwrap();
        delete(&db, &found.id, 3).unwrap();
        let again = add_found(&db, &found, 4).unwrap();
        assert_eq!((again.id.as_str(), again.sync_state.as_str()), (found.id.as_str(), SYNC_CHANGED));
    }
}
