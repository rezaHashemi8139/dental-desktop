//! Suppliers' invoices (suppliers.rs): medical supplies bought, and work done
//! outside the clinic, such as by labs. An invoice has items (name, unit, quantity, unit
//! price), an optional discount, and is paid by any number of payments, never more than its total. Nothing
//! derived is stored: an item's total is its quantity times its unit price, an invoice's total the sum of
//! its items less its discount, what was paid the sum of its payments, and what remains the
//! difference, so changing or deleting anything can never leave a total behind.
//!
//! Every change to an invoice or its payments is kept in `invoice_log`, with the
//! record as it became (or was, for a deletion). Deleting an invoice deletes its
//! payments too.
//!
//! Financial data: kept in the local database only (localdb::LOCAL_ONLY_TABLES),
//! never sent to the server. Who may see and record invoices depends on their role
//! (roles.rs); only whoever recorded an invoice or payment, or a role allowed to
//! manage all of them, can change or delete it.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::paging;
use crate::patients::contains_pattern;
use crate::payments::{check_reference, is_valid_amount, MAX_AMOUNT, METHODS};
use crate::roles::{self, EXPENSES_MANAGE_ALL};
use crate::{secure, suppliers};

pub const STATUS_CANCELED: &str = "canceled";
pub const STATUS_UNPAID: &str = "unpaid";
pub const STATUS_PARTIAL: &str = "partial";
pub const STATUS_PAID: &str = "paid";
pub const STATUS_OVERPAID: &str = "overpaid";

const ACTION_CREATE: &str = "create";
const ACTION_UPDATE: &str = "update";
const ACTION_CANCEL: &str = "cancel";
const ACTION_DELETE: &str = "delete";
/// What a log entry records (invoice_log.action).
#[allow(dead_code)] // Documents the values; the frontend translates each (`invoices.log.*`).
pub const LOG_ACTIONS: &[&str] = &[ACTION_CREATE, ACTION_UPDATE, ACTION_CANCEL, ACTION_DELETE];
const ENTITY_INVOICE: &str = "invoice";
const ENTITY_PAYMENT: &str = "payment";

const MAX_ITEMS: usize = 200;
const MAX_NAME_CHARS: usize = 200;
const MAX_UNIT_CHARS: usize = 30;
const MAX_NOTES_CHARS: usize = 1000;
const MAX_QUANTITY: f64 = 1e9;
/// Totals are rounded to this many decimal places of the stored amount.
const MONEY_DECIMALS: i32 = 2;
/// Differences smaller than this are rounding, not money.
const MONEY_EPSILON: f64 = 0.005;
/// Invoices per page of the list.

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

/// `amount` rounded to MONEY_DECIMALS places.
pub fn round_money(amount: f64) -> f64 {
    let scale = 10f64.powi(MONEY_DECIMALS);
    (amount * scale).round() / scale
}

/// `text` trimmed, refused when longer than `max` characters.
fn optional_text(text: &str, max: usize) -> Result<&str, Message> {
    let text = text.trim();
    if text.chars().count() > max {
        return Err(err("patients.errors.tooLong").with("max", max));
    }
    Ok(text)
}

/// Checks that the logged-in user may change an invoice or payment recorded by
/// `recorded_by` (hex): whoever recorded it, or a role allowed to manage them all.
fn check_change(session: &SessionInfo, recorded_by: &str) -> Result<(), Message> {
    if recorded_by != session.user_id && !roles::can(session, EXPENSES_MANAGE_ALL) {
        return Err(err("invoices.errors.notAllowed"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Invoices

/// An item as typed in the invoice form.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemInput {
    pub name: String,
    /// E.g. piece, box, kg; empty if not given.
    #[serde(default)]
    pub unit: String,
    pub quantity: f64,
    /// Stored amount (src/i18n/currency.ts); 0 for something free.
    pub unit_price: f64,
}

/// An invoice as typed in its form (src/lib/invoices.ts). Its number is given here.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceInput {
    /// suppliers.id (hex).
    pub supplier_id: String,
    /// Unix milliseconds.
    pub issued_at: i64,
    #[serde(default)]
    pub notes: String,
    pub items: Vec<ItemInput>,
    /// Stored amount taken off the items' total; 0 for none, never more than it.
    #[serde(default)]
    pub discount: f64,
}

/// An item as stored, with its total.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub name: String,
    pub unit: String,
    pub quantity: f64,
    pub unit_price: f64,
    /// quantity × unit_price, rounded.
    pub total: f64,
}

/// An invoice with its totals, without its items.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceSummary {
    pub id: String,
    pub number: i64,
    pub supplier_id: String,
    pub supplier_name: String,
    pub issued_at: i64,
    pub notes: String,
    pub canceled_at: Option<i64>,
    /// The sum of its items' totals.
    pub subtotal: f64,
    pub discount: f64,
    /// What is owed for it: subtotal − discount.
    pub total: f64,
    /// The sum of its payments.
    pub paid: f64,
    /// What is still owed: total − paid, or −paid once canceled. Below 0 when overpaid.
    pub remaining: f64,
    /// One of the STATUS_* values.
    pub status: String,
    /// Local user id (hex) of who recorded it.
    pub recorded_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Refused with `key` when more was paid on `invoice` than its total.
fn check_not_overpaid(invoice: &InvoiceSummary, key: &str) -> Result<(), Message> {
    if invoice.paid > invoice.total + MONEY_EPSILON {
        return Err(err(key));
    }
    Ok(())
}

/// What is owed, by the totals of an invoice: (remaining, status).
fn balance(total: f64, paid: f64, canceled: bool) -> (f64, &'static str) {
    let owed = if canceled { 0.0 } else { total };
    let remaining = round_money(owed - paid);
    let status = if canceled {
        STATUS_CANCELED
    } else if remaining > MONEY_EPSILON {
        if paid > MONEY_EPSILON {
            STATUS_PARTIAL
        } else {
            STATUS_UNPAID
        }
    } else if remaining < -MONEY_EPSILON {
        STATUS_OVERPAID
    } else {
        STATUS_PAID
    };
    (remaining, status)
}

/// SQL for the sum of an invoice's items (its total before i.discount) and its paid amount, of the invoice `i`.
const SUBTOTAL_SQL: &str = "coalesce((SELECT sum(round(quantity * unit_price, 2)) FROM invoice_items WHERE invoice_id = i.id), 0)";
const PAID_SQL: &str = "coalesce((SELECT sum(amount) FROM invoice_payments WHERE invoice_id = i.id), 0)";

fn summary_columns() -> String {
    format!(
        "i.id, i.number, i.supplier_id, coalesce(s.name, ''), i.issued_at, i.notes, i.canceled_at,
         {SUBTOTAL_SQL}, {PAID_SQL}, i.recorded_by, i.created_at, i.updated_at, i.discount"
    )
}
const FROM: &str = "invoices i LEFT JOIN suppliers s ON s.id = i.supplier_id";

fn summary_from_row(row: &Row) -> rusqlite::Result<InvoiceSummary> {
    let canceled_at: Option<i64> = row.get(6)?;
    let subtotal = round_money(row.get(7)?);
    let discount: f64 = row.get(12)?;
    let total = round_money(subtotal - discount);
    let paid = round_money(row.get(8)?);
    let (remaining, status) = balance(total, paid, canceled_at.is_some());
    Ok(InvoiceSummary {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        number: row.get(1)?,
        supplier_id: hex::encode(row.get::<_, Vec<u8>>(2)?),
        supplier_name: row.get(3)?,
        issued_at: row.get(4)?,
        notes: row.get(5)?,
        canceled_at,
        subtotal,
        discount,
        total,
        paid,
        remaining,
        status: status.to_owned(),
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(9)?),
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn find(db: &Connection, id: &[u8]) -> Result<Option<InvoiceSummary>, Message> {
    db.query_row(&format!("SELECT {} FROM {FROM} WHERE i.id = ?1", summary_columns()), [id], summary_from_row)
        .optional()
        .map_err(internal)
}

fn items(db: &Connection, invoice: &[u8]) -> Result<Vec<Item>, Message> {
    let mut statement = db
        .prepare("SELECT id, name, unit, quantity, unit_price FROM invoice_items WHERE invoice_id = ?1 ORDER BY position")
        .map_err(internal)?;
    let rows = statement
        .query_map([invoice], |row| {
            let (quantity, unit_price): (f64, f64) = (row.get(3)?, row.get(4)?);
            Ok(Item {
                id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                name: row.get(1)?,
                unit: row.get(2)?,
                quantity,
                unit_price,
                total: round_money(quantity * unit_price),
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// What a log entry is about: a record of an invoice, and what was done to it.
struct Change<'a> {
    invoice: &'a [u8],
    entity: &'a str,
    entity_id: &'a [u8],
    action: &'a str,
}

/// Adds an entry to the log of `change.invoice`, with `data` as the record's state.
fn log(db: &Connection, session: &SessionInfo, change: Change, data: &serde_json::Value, now: i64) -> Result<(), Message> {
    let recorded_by = parse_id(&session.user_id, "errors.unknown")?;
    db.execute(
        "INSERT INTO invoice_log (id, invoice_id, entity, entity_id, action, data, recorded_by, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            *secure::random_bytes::<16>(),
            change.invoice,
            change.entity,
            change.entity_id,
            change.action,
            data.to_string(),
            recorded_by,
            now
        ],
    )
    .map_err(internal)?;
    Ok(())
}

/// Logs `action` on the invoice `id`, kept as `invoice` with its current items.
fn log_invoice(db: &Connection, session: &SessionInfo, id: &[u8], action: &str, invoice: &InvoiceSummary, now: i64) -> Result<(), Message> {
    let data = json!({ "invoice": invoice, "items": items(db, id)? });
    log(db, session, Change { invoice: id, entity: ENTITY_INVOICE, entity_id: id, action }, &data, now)
}

/// Logs `action` on `payment` of the invoice `invoice`.
fn log_payment(db: &Connection, session: &SessionInfo, invoice: &[u8], payment: &Payment, action: &str, now: i64) -> Result<(), Message> {
    let id = parse_id(&payment.id, "invoices.errors.paymentNotFound")?;
    log(db, session, Change { invoice, entity: ENTITY_PAYMENT, entity_id: &id, action }, &json!(payment), now)
}

/// Checks typed items: trimmed, at least one, and a total that fits. Returns them with their total.
fn check_items(items: &[ItemInput]) -> Result<(Vec<ItemInput>, f64), Message> {
    if items.is_empty() {
        return Err(err("invoices.errors.noItems"));
    }
    if items.len() > MAX_ITEMS {
        return Err(err("invoices.errors.tooManyItems").with("max", MAX_ITEMS));
    }
    let mut checked = Vec::with_capacity(items.len());
    let mut total = 0.0;
    for item in items {
        let name = optional_text(&item.name, MAX_NAME_CHARS)?;
        if name.is_empty() {
            return Err(err("invoices.errors.itemNameRequired"));
        }
        let unit = optional_text(&item.unit, MAX_UNIT_CHARS)?;
        if !(item.quantity.is_finite() && item.quantity > 0.0 && item.quantity <= MAX_QUANTITY) {
            return Err(err("invoices.errors.invalidQuantity"));
        }
        if !(item.unit_price.is_finite() && (0.0..=MAX_AMOUNT).contains(&item.unit_price)) {
            return Err(err("invoices.errors.invalidUnitPrice"));
        }
        total += round_money(item.quantity * item.unit_price);
        checked.push(ItemInput { name: name.to_owned(), unit: unit.to_owned(), ..*item });
    }
    if total > MAX_AMOUNT {
        return Err(err("invoices.errors.invalidUnitPrice"));
    }
    Ok((checked, total))
}

/// Records an invoice (no `id`), with the next number, or changes one that is not
/// canceled: its items are replaced by `input`'s, refused if they total less than was paid.
pub fn save(db: &Connection, session: &SessionInfo, id: Option<&str>, input: &InvoiceInput, now: i64) -> Result<InvoiceSummary, Message> {
    let supplier = parse_id(&input.supplier_id, "suppliers.errors.notFound")?;
    if !suppliers::listed(db, &supplier)? {
        return Err(err("suppliers.errors.notFound"));
    }
    if input.issued_at <= 0 {
        return Err(err("invoices.errors.invalidDate"));
    }
    let notes = optional_text(&input.notes, MAX_NOTES_CHARS)?;
    let (items, subtotal) = check_items(&input.items)?;
    if !(input.discount.is_finite() && input.discount >= 0.0 && input.discount <= subtotal + MONEY_EPSILON) {
        return Err(err("invoices.errors.invalidDiscount"));
    }

    let tx = db.unchecked_transaction().map_err(internal)?;
    let (target, action) = match id {
        None => {
            let target = *secure::random_bytes::<16>();
            let number: i64 =
                tx.query_row("SELECT coalesce(max(number), 0) + 1 FROM invoices", [], |row| row.get(0)).map_err(internal)?;
            let recorded_by = parse_id(&session.user_id, "errors.unknown")?;
            tx.execute(
                "INSERT INTO invoices (id, number, supplier_id, issued_at, notes, discount, recorded_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![target, number, supplier, input.issued_at, notes, input.discount, recorded_by, now],
            )
            .map_err(internal)?;
            (target, ACTION_CREATE)
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "invoices.errors.notFound")?;
            let existing = find(&tx, &target)?.ok_or_else(|| err("invoices.errors.notFound"))?;
            check_change(session, &existing.recorded_by)?;
            if existing.canceled_at.is_some() {
                return Err(err("invoices.errors.canceled"));
            }
            tx.execute(
                "UPDATE invoices SET supplier_id = ?2, issued_at = ?3, notes = ?4, discount = ?5, updated_at = ?6 WHERE id = ?1",
                params![target, supplier, input.issued_at, notes, input.discount, now],
            )
            .map_err(internal)?;
            tx.execute("DELETE FROM invoice_items WHERE invoice_id = ?1", [target]).map_err(internal)?;
            (target, ACTION_UPDATE)
        }
    };
    for (position, item) in items.iter().enumerate() {
        tx.execute(
            "INSERT INTO invoice_items (id, invoice_id, position, name, unit, quantity, unit_price)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![*secure::random_bytes::<16>(), target, position as i64, item.name, item.unit, item.quantity, item.unit_price],
        )
        .map_err(internal)?;
    }
    let saved = find(&tx, &target)?.ok_or_else(|| internal("saved invoice not found"))?;
    check_not_overpaid(&saved, "invoices.errors.totalBelowPaid")?;
    log_invoice(&tx, session, &target, action, &saved, now)?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}


/// Cancels an invoice: it no longer counts as owed. Its payments stay, as money the
/// supplier owes back unless it is settled otherwise.
pub fn cancel(db: &Connection, session: &SessionInfo, id: &str, now: i64) -> Result<InvoiceSummary, Message> {
    let target = parse_id(id, "invoices.errors.notFound")?;
    let existing = find(db, &target)?.ok_or_else(|| err("invoices.errors.notFound"))?;
    check_change(session, &existing.recorded_by)?;
    if existing.canceled_at.is_some() {
        return Err(err("invoices.errors.canceled"));
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute("UPDATE invoices SET canceled_at = ?2, updated_at = ?2 WHERE id = ?1", params![target, now]).map_err(internal)?;
    let canceled = find(&tx, &target)?.ok_or_else(|| internal("canceled invoice not found"))?;
    log_invoice(&tx, session, &target, ACTION_CANCEL, &canceled, now)?;
    tx.commit().map_err(internal)?;
    Ok(canceled)
}

/// Deletes an invoice that has no payments, with its items. Its log stays.
pub fn delete(db: &Connection, session: &SessionInfo, id: &str, now: i64) -> Result<(), Message> {
    let target = parse_id(id, "invoices.errors.notFound")?;
    let existing = find(db, &target)?.ok_or_else(|| err("invoices.errors.notFound"))?;
    check_change(session, &existing.recorded_by)?;
    let payments = payments_of(db, &target)?;
    for payment in &payments {
        check_change(session, &payment.recorded_by)?;
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    for payment in &payments {
        log_payment(&tx, session, &target, payment, ACTION_DELETE, now)?;
    }
    log_invoice(&tx, session, &target, ACTION_DELETE, &existing, now)?;
    tx.execute("DELETE FROM invoice_payments WHERE invoice_id = ?1", [target]).map_err(internal)?;
    tx.execute("DELETE FROM invoice_items WHERE invoice_id = ?1", [target]).map_err(internal)?;
    tx.execute("DELETE FROM invoices WHERE id = ?1", [target]).map_err(internal)?;
    tx.commit().map_err(internal)
}

/// Which invoices to list (src/lib/invoices.ts). Every field narrows the list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceFilter {
    #[serde(default)]
    pub supplier_id: Option<String>,
    /// Only those not canceled with something still owed.
    #[serde(default)]
    pub open_only: bool,
    /// Contained in the supplier's name or notes, or the invoice number; empty for all.
    #[serde(default)]
    pub query: String,
    /// From 1; 0 means 1.
    #[serde(default)]
    pub page: u32,
    /// Rows per page (paging.rs).
    #[serde(default)]
    pub page_size: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoicePage {
    /// Newest first.
    pub invoices: Vec<InvoiceSummary>,
    pub total: i64,
    pub page_size: i64,
}

pub fn list(db: &Connection, filter: &InvoiceFilter) -> Result<InvoicePage, Message> {
    let supplier = match filter.supplier_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(id) => Some(parse_id(id, "suppliers.errors.notFound")?),
    };
    let query = filter.query.trim();
    let where_clause = format!(
        "WHERE (?1 IS NULL OR i.supplier_id = ?1)
           AND (NOT ?2 OR (i.canceled_at IS NULL AND round({SUBTOTAL_SQL} - i.discount - {PAID_SQL}, 2) > 0))
           AND (?3 = '%%' OR s.name LIKE ?3 ESCAPE '\\' OR i.notes LIKE ?3 ESCAPE '\\' OR CAST(i.number AS TEXT) = ?4)"
    );
    let pattern = contains_pattern(query);
    let total: i64 = db
        .query_row(
            &format!("SELECT count(*) FROM {FROM} {where_clause}"),
            params![supplier, filter.open_only, pattern, query],
            |row| row.get(0),
        )
        .map_err(internal)?;
    let (limit, offset) = paging::limits(filter.page, filter.page_size);
    let mut statement = db
        .prepare(&format!(
            "SELECT {} FROM {FROM} {where_clause} ORDER BY i.issued_at DESC, i.number DESC LIMIT ?5 OFFSET ?6",
            summary_columns()
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(params![supplier, filter.open_only, pattern, query, limit, offset], summary_from_row)
        .map_err(internal)?;
    let invoices = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    Ok(InvoicePage { invoices, total, page_size: limit })
}

// ---------------------------------------------------------------------------
// Payments

/// A payment as typed in its form (src/lib/invoices.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaymentInput {
    /// invoices.id (hex).
    pub invoice_id: String,
    /// Stored amount (src/i18n/currency.ts), always positive.
    pub amount: f64,
    /// One of payments::METHODS.
    pub method: String,
    /// Unix milliseconds.
    pub paid_at: i64,
    #[serde(default)]
    pub reference: String,
    /// What it was for.
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Payment {
    pub id: String,
    pub invoice_id: String,
    pub amount: f64,
    pub method: String,
    pub paid_at: i64,
    pub reference: String,
    pub notes: String,
    /// Local user id (hex) of who recorded it.
    pub recorded_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const PAYMENT_COLUMNS: &str = "id, invoice_id, amount, method, paid_at, reference, notes, recorded_by, created_at, updated_at";

fn payment_from_row(row: &Row) -> rusqlite::Result<Payment> {
    Ok(Payment {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        invoice_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        amount: row.get(2)?,
        method: row.get(3)?,
        paid_at: row.get(4)?,
        reference: row.get(5)?,
        notes: row.get(6)?,
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(7)?),
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn find_payment(db: &Connection, id: &[u8]) -> Result<Option<Payment>, Message> {
    db.query_row(&format!("SELECT {PAYMENT_COLUMNS} FROM invoice_payments WHERE id = ?1"), [id], payment_from_row)
        .optional()
        .map_err(internal)
}

/// Records a payment of an invoice that is not canceled (no `id`), or changes one.
/// Refused if the invoice's payments would then total more than the invoice.
pub fn save_payment(db: &Connection, session: &SessionInfo, id: Option<&str>, input: &PaymentInput, now: i64) -> Result<Payment, Message> {
    let invoice = parse_id(&input.invoice_id, "invoices.errors.notFound")?;
    let existing_invoice = find(db, &invoice)?.ok_or_else(|| err("invoices.errors.notFound"))?;
    if !is_valid_amount(input.amount) {
        return Err(err("payments.errors.invalidAmount"));
    }
    let method = input.method.trim();
    if !METHODS.contains(&method) {
        return Err(err("payments.errors.invalidMethod"));
    }
    if input.paid_at <= 0 {
        return Err(err("payments.errors.invalidDate"));
    }
    let reference = check_reference(&input.reference)?;
    let notes = optional_text(&input.notes, MAX_NOTES_CHARS)?;

    let tx = db.unchecked_transaction().map_err(internal)?;
    let (target, action) = match id {
        None => {
            if existing_invoice.canceled_at.is_some() {
                return Err(err("invoices.errors.canceled"));
            }
            let target = *secure::random_bytes::<16>();
            let recorded_by = parse_id(&session.user_id, "errors.unknown")?;
            tx.execute(
                "INSERT INTO invoice_payments (id, invoice_id, amount, method, paid_at, reference, notes, recorded_by,
                    created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                params![target, invoice, input.amount, method, input.paid_at, reference, notes, recorded_by, now],
            )
            .map_err(internal)?;
            (target, ACTION_CREATE)
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "invoices.errors.paymentNotFound")?;
            let existing = find_payment(&tx, &target)?.ok_or_else(|| err("invoices.errors.paymentNotFound"))?;
            check_change(session, &existing.recorded_by)?;
            // A payment stays with its invoice.
            if existing.invoice_id != hex::encode(invoice) {
                return Err(err("invoices.errors.paymentNotFound"));
            }
            tx.execute(
                "UPDATE invoice_payments SET amount = ?2, method = ?3, paid_at = ?4, reference = ?5, notes = ?6,
                    updated_at = ?7
                 WHERE id = ?1",
                params![target, input.amount, method, input.paid_at, reference, notes, now],
            )
            .map_err(internal)?;
            (target, ACTION_UPDATE)
        }
    };
    check_not_overpaid(&find(&tx, &invoice)?.ok_or_else(|| internal("paid invoice not found"))?, "invoices.errors.overpaid")?;
    let saved = find_payment(&tx, &target)?.ok_or_else(|| internal("saved payment not found"))?;
    log_payment(&tx, session, &invoice, &saved, action, now)?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// Deletes a payment. The log keeps it as it was.
pub fn delete_payment(db: &Connection, session: &SessionInfo, id: &str, now: i64) -> Result<(), Message> {
    let target = parse_id(id, "invoices.errors.paymentNotFound")?;
    let existing = find_payment(db, &target)?.ok_or_else(|| err("invoices.errors.paymentNotFound"))?;
    check_change(session, &existing.recorded_by)?;
    let invoice = parse_id(&existing.invoice_id, "invoices.errors.notFound")?;
    let tx = db.unchecked_transaction().map_err(internal)?;
    log_payment(&tx, session, &invoice, &existing, ACTION_DELETE, now)?;
    tx.execute("DELETE FROM invoice_payments WHERE id = ?1", [target]).map_err(internal)?;
    tx.commit().map_err(internal)
}

// ---------------------------------------------------------------------------
// Details and balances

/// One change in an invoice's log.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    /// "invoice" or "payment".
    pub entity: String,
    pub entity_id: String,
    /// One of LOG_ACTIONS.
    pub action: String,
    /// Local user id (hex) of who made it.
    pub recorded_by: String,
    pub recorded_at: i64,
}

/// An invoice with its items, payments (newest first) and log (newest first).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceDetails {
    pub invoice: InvoiceSummary,
    pub items: Vec<Item>,
    pub payments: Vec<Payment>,
    pub log: Vec<LogEntry>,
}

/// The payments of `invoice`, the latest first.
fn payments_of(db: &Connection, invoice: &[u8]) -> Result<Vec<Payment>, Message> {
    db.prepare(&format!(
        "SELECT {PAYMENT_COLUMNS} FROM invoice_payments WHERE invoice_id = ?1 ORDER BY paid_at DESC, created_at DESC"
    ))
    .and_then(|mut statement| statement.query_map([invoice], payment_from_row)?.collect())
    .map_err(internal)
}

pub fn details(db: &Connection, id: &str) -> Result<InvoiceDetails, Message> {
    let target = parse_id(id, "invoices.errors.notFound")?;
    let invoice = find(db, &target)?.ok_or_else(|| err("invoices.errors.notFound"))?;
    let payments = payments_of(db, &target)?;
    let log = db
        .prepare(
            "SELECT entity, entity_id, action, recorded_by, recorded_at FROM invoice_log WHERE invoice_id = ?1
             ORDER BY recorded_at DESC, rowid DESC",
        )
        .and_then(|mut statement| {
            statement
                .query_map([target], |row| {
                    Ok(LogEntry {
                        entity: row.get(0)?,
                        entity_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
                        action: row.get(2)?,
                        recorded_by: hex::encode(row.get::<_, Vec<u8>>(3)?),
                        recorded_at: row.get(4)?,
                    })
                })?
                .collect()
        })
        .map_err(internal)?;
    Ok(InvoiceDetails { invoice, items: items(db, &target)?, payments, log })
}

/// What the clinic owes a supplier over all its invoices not canceled.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplierBalance {
    pub supplier_id: String,
    pub supplier_name: String,
    pub invoice_count: i64,
    /// The totals of its invoices, discounts taken off.
    pub invoiced: f64,
    /// Everything paid on them, canceled ones included.
    pub paid: f64,
    /// invoiced − paid; below 0 when the supplier was paid more.
    pub outstanding: f64,
}

/// The balance of every supplier with invoices, biggest outstanding first.
pub fn supplier_balances(db: &Connection) -> Result<Vec<SupplierBalance>, Message> {
    let mut statement = db
        .prepare(&format!(
            "SELECT i.supplier_id, coalesce(s.name, ''), count(*),
                sum(CASE WHEN i.canceled_at IS NULL THEN {SUBTOTAL_SQL} - i.discount ELSE 0 END), sum({PAID_SQL})
             FROM {FROM} GROUP BY i.supplier_id"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map([], |row| {
            let (invoiced, paid) = (round_money(row.get(3)?), round_money(row.get(4)?));
            Ok(SupplierBalance {
                supplier_id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                supplier_name: row.get(1)?,
                invoice_count: row.get(2)?,
                invoiced,
                paid,
                outstanding: round_money(invoiced - paid),
            })
        })
        .map_err(internal)?;
    let mut balances: Vec<SupplierBalance> = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    balances.sort_by(|a, b| b.outstanding.total_cmp(&a.outstanding).then_with(|| a.supplier_name.cmp(&b.supplier_name)));
    Ok(balances)
}

/// The units written on invoice items so far, the most used first, to pick from on the next ones.
pub fn units(db: &Connection) -> Result<Vec<String>, Message> {
    let mut statement = db
        .prepare("SELECT unit FROM invoice_items WHERE unit <> '' GROUP BY unit ORDER BY count(*) DESC, unit")
        .map_err(internal)?;
    let rows = statement.query_map([], |row| row.get(0)).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER};
    use crate::suppliers::{self, SupplierInput};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-invoices-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[7u8; 32]).unwrap()
    }

    fn session(user: u8, permissions: &[&str]) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
            username: format!("user{user}"),
            full_name: String::new(),
            role: ROLE_MANAGER.into(),
            permissions: permissions.iter().map(|p| p.to_string()).collect(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    fn manager() -> SessionInfo {
        session(1, &[roles::EXPENSES_VIEW, roles::EXPENSES_RECORD, EXPENSES_MANAGE_ALL])
    }

    fn supplier(db: &Connection, name: &str) -> String {
        let input = SupplierInput {
            kind: suppliers::KIND_WORKSHOP.into(),
            name: name.into(),
            mobile: String::new(),
            landline: String::new(),
            address: String::new(),
            city_id: 0,
            notes: String::new(),
        };
        suppliers::save(db, None, &input, 1).unwrap().id
    }

    fn item(name: &str, quantity: f64, unit_price: f64) -> ItemInput {
        ItemInput { name: name.into(), unit: "box".into(), quantity, unit_price }
    }

    fn invoice(supplier_id: &str, items: Vec<ItemInput>) -> InvoiceInput {
        InvoiceInput { supplier_id: supplier_id.into(), issued_at: 100, notes: String::new(), items, discount: 0.0 }
    }

    fn payment(invoice_id: &str, amount: f64) -> PaymentInput {
        PaymentInput {
            invoice_id: invoice_id.into(),
            amount,
            method: "cardToCard".into(),
            paid_at: 200,
            reference: String::new(),
            notes: String::new(),
        }
    }

    #[test]
    fn totals_come_from_items_and_payments() {
        let db = database("totals");
        let user = manager();
        let lab = supplier(&db, "Lab");
        let first = save(&db, &user, None, &invoice(&lab, vec![item("Gloves", 3.0, 1_250_000.0), item("Cement", 0.5, 333.34)]), 1).unwrap();
        assert_eq!(first.number, 1);
        assert_eq!(first.total, 3_750_166.67, "3,750,000 + 166.67");
        assert_eq!((first.paid, first.remaining, first.status.as_str()), (0.0, 3_750_166.67, STATUS_UNPAID));
        let second = save(&db, &user, None, &invoice(&lab, vec![item("Crown", 1.0, 1_000.0)]), 2).unwrap();
        assert_eq!(second.number, 2);

        let paid = save_payment(&db, &user, None, &payment(&first.id, 1_000_000.0), 3).unwrap();
        let partial = details(&db, &first.id).unwrap().invoice;
        assert_eq!((partial.paid, partial.remaining, partial.status.as_str()), (1_000_000.0, 2_750_166.67, STATUS_PARTIAL));
        save_payment(&db, &user, None, &payment(&first.id, 2_750_166.67), 4).unwrap();
        assert_eq!(details(&db, &first.id).unwrap().invoice.status, STATUS_PAID);

        // Payments never total more than the invoice; a change of one counts at once.
        let overpaid = |id: Option<&str>, amount: f64| save_payment(&db, &user, id, &payment(&first.id, amount), 5).unwrap_err().key;
        assert_eq!(overpaid(Some(&paid.id), 1_500_000.0), "invoices.errors.overpaid");
        assert_eq!(overpaid(None, 0.01), "invoices.errors.overpaid");
        save_payment(&db, &user, Some(&paid.id), &payment(&first.id, 500_000.0), 5).unwrap();
        assert_eq!(details(&db, &first.id).unwrap().invoice.remaining, 500_000.0);
        delete_payment(&db, &user, &paid.id, 6).unwrap();
        assert_eq!(details(&db, &first.id).unwrap().invoice.remaining, 1_000_000.0);

        // Editing replaces the items, never below what was paid.
        let below = save(&db, &user, Some(&first.id), &invoice(&lab, vec![item("Gloves", 1.0, 1_000.0)]), 7);
        assert_eq!(below.unwrap_err().key, "invoices.errors.totalBelowPaid");
        let edited = save(&db, &user, Some(&first.id), &invoice(&lab, vec![item("Gloves", 1.0, 2_750_166.67)]), 7).unwrap();
        assert_eq!((edited.number, edited.total, edited.status.as_str()), (1, 2_750_166.67, STATUS_PAID));
        assert_eq!(details(&db, &first.id).unwrap().items.len(), 1);

        let balances = supplier_balances(&db).unwrap();
        assert_eq!(balances.len(), 1);
        assert_eq!((balances[0].invoice_count, balances[0].invoiced, balances[0].paid, balances[0].outstanding), (2, 2_751_166.67, 2_750_166.67, 1_000.0));

        let open = list(&db, &InvoiceFilter { open_only: true, ..Default::default() }).unwrap();
        assert_eq!(open.invoices.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), [second.id.as_str()]);
        assert_eq!(list(&db, &InvoiceFilter { query: "2".into(), ..Default::default() }).unwrap().total, 1, "by number");
    }

    #[test]
    fn a_discount_lowers_the_total() {
        let db = database("discount");
        let user = manager();
        let lab = supplier(&db, "Lab");
        let discounted = |discount: f64| InvoiceInput { discount, ..invoice(&lab, vec![item("Crown", 2.0, 1_000.0)]) };
        let saved = save(&db, &user, None, &discounted(300.0), 1).unwrap();
        assert_eq!((saved.subtotal, saved.discount, saved.total, saved.remaining), (2_000.0, 300.0, 1_700.0, 1_700.0));

        // Payments count against the total after the discount.
        assert_eq!(save_payment(&db, &user, None, &payment(&saved.id, 1_800.0), 2).unwrap_err().key, "invoices.errors.overpaid");
        save_payment(&db, &user, None, &payment(&saved.id, 1_700.0), 2).unwrap();
        assert_eq!(details(&db, &saved.id).unwrap().invoice.status, STATUS_PAID);
        assert!(list(&db, &InvoiceFilter { open_only: true, ..Default::default() }).unwrap().invoices.is_empty());
        assert_eq!(supplier_balances(&db).unwrap()[0].invoiced, 1_700.0);
        // A bigger discount would leave the total below what was paid.
        assert_eq!(save(&db, &user, Some(&saved.id), &discounted(400.0), 3).unwrap_err().key, "invoices.errors.totalBelowPaid");

        for discount in [-1.0, 2_000.01, f64::NAN] {
            assert_eq!(save(&db, &user, None, &discounted(discount), 4).unwrap_err().key, "invoices.errors.invalidDiscount");
        }
        assert_eq!(save(&db, &user, None, &discounted(2_000.0), 4).unwrap().status, STATUS_PAID, "a discount of the whole total");
    }

    #[test]
    fn units_come_from_the_items() {
        let db = database("units");
        let user = manager();
        let lab = supplier(&db, "Lab");
        assert!(units(&db).unwrap().is_empty());
        let unit = |unit: &str| ItemInput { unit: unit.into(), ..item("Glue", 1.0, 1.0) };
        save(&db, &user, None, &invoice(&lab, vec![unit(" gram "), unit("box"), unit("")]), 1).unwrap();
        save(&db, &user, None, &invoice(&lab, vec![unit("gram")]), 2).unwrap();
        assert_eq!(units(&db).unwrap(), ["gram", "box"], "trimmed, the most used first, none without a unit");
    }

    #[test]
    fn canceling_and_deleting_keep_the_history() {
        let db = database("cancel");
        let user = manager();
        let lab = supplier(&db, "Lab");
        let unpaid = save(&db, &user, None, &invoice(&lab, vec![item("Crown", 1.0, 1_000.0)]), 1).unwrap();
        let paid = save(&db, &user, None, &invoice(&lab, vec![item("Bridge", 1.0, 5_000.0)]), 2).unwrap();
        save_payment(&db, &user, None, &payment(&paid.id, 2_000.0), 3).unwrap();

        let canceled = cancel(&db, &user, &paid.id, 4).unwrap();
        assert_eq!((canceled.status.as_str(), canceled.remaining), (STATUS_CANCELED, -2_000.0));
        assert_eq!(save_payment(&db, &user, None, &payment(&paid.id, 1.0), 5).unwrap_err().key, "invoices.errors.canceled");
        assert_eq!(save(&db, &user, Some(&paid.id), &invoice(&lab, vec![item("X", 1.0, 1.0)]), 5).unwrap_err().key, "invoices.errors.canceled");
        let log = details(&db, &paid.id).unwrap().log;
        assert_eq!(log.iter().map(|e| (e.entity.as_str(), e.action.as_str())).collect::<Vec<_>>(), [
            (ENTITY_INVOICE, ACTION_CANCEL),
            (ENTITY_PAYMENT, ACTION_CREATE),
            (ENTITY_INVOICE, ACTION_CREATE)
        ]);

        delete(&db, &user, &unpaid.id, 6).unwrap();
        assert_eq!(details(&db, &unpaid.id).unwrap_err().key, "invoices.errors.notFound");
        let kept: i64 = db.query_row("SELECT count(*) FROM invoice_log WHERE invoice_id = ?1", [parse_id(&unpaid.id, "").unwrap()], |row| row.get(0)).unwrap();
        assert_eq!(kept, 2, "created and deleted");
        let items: i64 = db.query_row("SELECT count(*) FROM invoice_items", [], |row| row.get(0)).unwrap();
        assert_eq!(items, 1, "only the canceled invoice's");

        // Deleting one with payments deletes them too; the log keeps them.
        delete(&db, &user, &paid.id, 7).unwrap();
        let payments: i64 = db.query_row("SELECT count(*) FROM invoice_payments", [], |row| row.get(0)).unwrap();
        assert_eq!(payments, 0);
        let logged: Vec<(String, String)> = db
            .prepare("SELECT entity, action FROM invoice_log WHERE invoice_id = ?1 AND recorded_at = 7 ORDER BY rowid")
            .unwrap()
            .query_map([parse_id(&paid.id, "").unwrap()], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(logged, [(ENTITY_PAYMENT.to_owned(), ACTION_DELETE.to_owned()), (ENTITY_INVOICE.to_owned(), ACTION_DELETE.to_owned())]);
    }

    #[test]
    fn checks_input_and_access() {
        let db = database("checks");
        let user = manager();
        let lab = supplier(&db, "Lab");
        let key = |input: &InvoiceInput| save(&db, &user, None, input, 1).unwrap_err().key;
        assert_eq!(key(&invoice(&lab, vec![])), "invoices.errors.noItems");
        assert_eq!(key(&invoice(&lab, vec![item(" ", 1.0, 1.0)])), "invoices.errors.itemNameRequired");
        assert_eq!(key(&invoice(&lab, vec![item("X", 0.0, 1.0)])), "invoices.errors.invalidQuantity");
        assert_eq!(key(&invoice(&lab, vec![item("X", 1.0, -1.0)])), "invoices.errors.invalidUnitPrice");
        assert_eq!(key(&invoice(&lab, vec![item("X", 1e9, MAX_AMOUNT)])), "invoices.errors.invalidUnitPrice");
        assert_eq!(key(&invoice(&hex::encode([9u8; 16]), vec![item("X", 1.0, 1.0)])), "suppliers.errors.notFound");


        // Only the recorder, or a role managing all, changes an invoice or payment.
        let recorder = session(2, &[roles::EXPENSES_VIEW, roles::EXPENSES_RECORD]);
        let saved = save(&db, &recorder, None, &invoice(&lab, vec![item("X", 1.0, 10.0)]), 4).unwrap();
        let paid = save_payment(&db, &recorder, None, &payment(&saved.id, 5.0), 5).unwrap();
        let stranger = session(3, &[roles::EXPENSES_VIEW, roles::EXPENSES_RECORD]);
        assert_eq!(cancel(&db, &stranger, &saved.id, 6).unwrap_err().key, "invoices.errors.notAllowed");
        assert_eq!(delete_payment(&db, &stranger, &paid.id, 6).unwrap_err().key, "invoices.errors.notAllowed");
        assert_eq!(save_payment(&db, &stranger, Some(&paid.id), &payment(&saved.id, 1.0), 6).unwrap_err().key, "invoices.errors.notAllowed");
        delete_payment(&db, &user, &paid.id, 7).unwrap();
        assert_eq!(save_payment(&db, &user, None, &payment(&saved.id, 0.0), 8).unwrap_err().key, "payments.errors.invalidAmount");
        // Deleting an invoice deletes its payments: each must be the session's to change.
        save_payment(&db, &user, None, &payment(&saved.id, 5.0), 9).unwrap();
        assert_eq!(delete(&db, &recorder, &saved.id, 10).unwrap_err().key, "invoices.errors.notAllowed");
        delete(&db, &user, &saved.id, 10).unwrap();
    }
}
