//! Makes the databases of two of the clinic's computers the same over the local network,
//! financial data included, which never goes to the server. This is the merging alone:
//! lan_share.rs decides with whom (both computers must have accepted), lan.rs carries it.
//!
//! Of each pair the computer with the smaller installation id leads (`lead`) and the other
//! answers (`answer`). The leader remembers the last version of every record both had
//! (`lan_base`) and merges against it:
//! - changed on one side only: the other side gets it, deletions included;
//! - changed on both: field by field; a field changed differently on both is a conflict
//!   (`lan_conflicts`): each side keeps its own value until someone chooses.
//!
//! Without a common version nothing is ever deleted. So clearing or restoring one database
//! never empties the other: each round that moves the common versions leaves the same random
//! mark on both sides, and when the marks differ the leader forgets the common versions.
//!
//! Records of the tables the server also syncs keep their `sync_state` along the way, so
//! whichever computer is online first sends them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use rusqlite::types::{Value as Cell, ValueRef};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::localdb::{SYNCED_TABLES, SYNC_CHANGED, SYNC_NEW};
use crate::{clock, patients, secure};

/// A message stays well below lan_channel::MAX_FRAME.
const MAX_MESSAGE: usize = 512 * 1024;
/// Entries of a manifest per message.
const MANIFEST_PAGE: usize = 4000;
/// The time of the last round is written at most this often (seconds).
const LAST_SYNCED_STEP: i64 = 30;
/// Passes per round at most: what one pass changed, the next one confirms.
const MAX_PASSES: usize = 4;
/// The `field` of a conflict about the whole record: deleted on one side, changed on the other.
pub const WHOLE_RECORD: &str = "";

/// How a table is shared.
struct Shared {
    name: &'static str,
    key: &'static [&'static str],
    /// Sent with a record, but a difference in them alone is not a change.
    carried: &'static [&'static str],
    /// Records are only ever added, never changed or deleted by the other side.
    add_only: bool,
    /// Rows of another table that belong to the record and have no identity of their own:
    /// (table, column naming the record, order).
    parts: Option<(&'static str, &'static str, &'static str)>,
    /// The record is not deleted while the table has rows naming it: (table, column).
    needed_by: Option<(&'static str, &'static str)>,
}

const fn shared(name: &'static str, key: &'static [&'static str], carried: &'static [&'static str]) -> Shared {
    Shared { name, key, carried, add_only: false, parts: None, needed_by: None }
}

const ID: &[&str] = &["id"];

/// Every shared table, those others refer to first. The rest stays on each computer: the
/// assistant's conversations, phones, what waits for or comes from the server, and this module's own.
const SHARED: &[Shared] = &[
    shared("roles", ID, &[]),
    // Everything but the role is a copy of the account on the server.
    shared("users", ID, &["username", "full_name", "birth_date", "is_doctor"]),
    Shared { add_only: true, ..shared("treatment_types", ID, &["name", "active"]) },
    shared("patients", ID, &[]),
    shared("suppliers", ID, &[]),
    // Who recorded what the server stores is the server's to say (sync.rs).
    shared("treatments", ID, &["recorded_by", "recorded_installation_id", "recorded_installation_name"]),
    shared("medical_alerts", ID, &["recorded_by"]),
    shared("patient_teeth", ID, &[]),
    shared("appointments", ID, &["recorded_by"]),
    shared("treatment_fees", &["treatment_id"], &[]),
    shared("patient_payments", ID, &[]),
    shared("expense_categories", ID, &[]),
    shared("expenses", ID, &[]),
    shared("invoice_payments", ID, &[]),
    Shared {
        parts: Some(("invoice_items", "invoice_id", "position")),
        needed_by: Some(("invoice_payments", "invoice_id")),
        ..shared("invoices", ID, &[])
    },
    shared("invoice_log", ID, &[]),
    shared("colleague_payments", ID, &[]),
    shared("work_hours", ID, &[]),
    shared("work_day_notes", &["user_id", "day"], &[]),
    shared("reminders", ID, &[]),
];

/// Columns of any table that never leave the computer.
const LOCAL_COLUMNS: &[&str] = &["file_number", "lan_enabled", "last_login_at"];
/// Columns of any table that are carried (`Shared::carried`).
const CARRIED_COLUMNS: &[&str] = &["created_at", "updated_at", "sync_state", "rejected_reason", "existing_id", "recorded_by"];
/// When something ended: ended on both sides, the earlier time stands.
const ENDED_COLUMNS: &[&str] = &["deleted_at", "archived_at", "canceled_at"];

fn find(table: &str) -> Option<&'static Shared> {
    SHARED.iter().find(|shared| shared.name == table)
}

/// A record: its columns, with blobs and reals tagged so they survive JSON exactly (`to_json`).
type Record = BTreeMap<String, Value>;
/// The records of a table: key and hash.
type Manifest = BTreeMap<String, String>;

impl Shared {
    fn is_carried(&self, column: &str) -> bool {
        CARRIED_COLUMNS.contains(&column) || self.carried.contains(&column)
    }

    /// The columns whose difference is a change.
    fn compared<'a>(&self, record: &'a Record) -> BTreeMap<&'a str, &'a Value> {
        record.iter().filter(|(column, _)| !self.add_only && !self.is_carried(column)).map(|(c, v)| (c.as_str(), v)).collect()
    }

    fn hash(&self, record: &Record) -> String {
        hash(&self.compared(record))
    }

    fn key_of(&self, record: &Record) -> String {
        json!(self.key.iter().map(|column| &record[*column]).collect::<Vec<_>>()).to_string()
    }

    fn key_condition(&self) -> String {
        self.key.iter().enumerate().map(|(i, column)| format!("{column} = ?{}", i + 1)).collect::<Vec<_>>().join(" AND ")
    }

    /// The columns shared, as this database has them.
    fn columns(&self, db: &Connection) -> rusqlite::Result<Vec<String>> {
        columns(db, self.name)
    }
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = db.prepare_cached("SELECT name FROM pragma_table_info(?1)")?;
    let names = statement.query_map([table], |row| row.get::<_, String>(0))?;
    names.filter(|name| !name.as_ref().is_ok_and(|name| LOCAL_COLUMNS.contains(&name.as_str()))).collect()
}

fn hash(value: &impl Serialize) -> String {
    hex::encode(secure::sha256(&serde_json::to_vec(value).expect("plain JSON")))
}

// ---------------------------------------------------------------------------
// Records and JSON

fn to_json(cell: ValueRef) -> Value {
    match cell {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => json!(number),
        ValueRef::Real(number) => json!({ "r": number.to_string() }),
        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
        ValueRef::Blob(bytes) => json!({ "b": hex::encode(bytes) }),
    }
}

/// None for what `to_json` never makes.
fn from_json(value: &Value) -> Option<Cell> {
    match value {
        Value::Null => Some(Cell::Null),
        Value::Number(number) => number.as_i64().map(Cell::Integer),
        Value::String(text) => Some(Cell::Text(text.clone())),
        Value::Object(tagged) => match (tagged.get("r"), tagged.get("b")) {
            (Some(Value::String(real)), None) => real.parse().ok().filter(|real: &f64| real.is_finite()).map(Cell::Real),
            (None, Some(Value::String(bytes))) => hex::decode(bytes).ok().map(Cell::Blob),
            _ => None,
        },
        _ => None,
    }
}

fn malformed(what: &str) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(format!("LAN sync: invalid {what}").into())
}

fn cells(values: &[&Value]) -> rusqlite::Result<Vec<Cell>> {
    values.iter().map(|value| from_json(value).ok_or_else(|| malformed("value"))).collect()
}

fn key_cells(shared: &Shared, key: &str) -> rusqlite::Result<Vec<Cell>> {
    let values: Vec<Value> = serde_json::from_str(key).map_err(|_| malformed("key"))?;
    if values.len() != shared.key.len() {
        return Err(malformed("key"));
    }
    cells(&values.iter().collect::<Vec<_>>())
}

/// Runs `each` on the records of `shared` that meet `condition`.
fn read_records(
    db: &Connection,
    shared: &Shared,
    condition: &str,
    values: Vec<Cell>,
    mut each: impl FnMut(Record),
) -> rusqlite::Result<()> {
    let columns = shared.columns(db)?;
    let mut statement = db.prepare_cached(&format!("SELECT {} FROM {} WHERE {condition}", columns.join(", "), shared.name))?;
    let mut rows = statement.query(params_from_iter(values))?;
    while let Some(row) = rows.next()? {
        let mut record = Record::new();
        for (i, column) in columns.iter().enumerate() {
            record.insert(column.clone(), to_json(row.get_ref(i)?));
        }
        if let Some((table, parent, order)) = shared.parts {
            let id = from_json(&record[shared.key[0]]).expect("made by to_json");
            record.insert(table.to_owned(), read_parts(db, table, parent, order, &id)?);
        }
        each(record);
    }
    Ok(())
}

/// The rows of `table` that belong to the record `id`, without their own ids: a list of objects.
fn read_parts(db: &Connection, table: &str, parent: &str, order: &str, id: &Cell) -> rusqlite::Result<Value> {
    let columns: Vec<String> = columns(db, table)?.into_iter().filter(|column| column != "id" && column != parent).collect();
    let mut statement =
        db.prepare_cached(&format!("SELECT {} FROM {table} WHERE {parent} = ?1 ORDER BY {order}, rowid", columns.join(", ")))?;
    let mut rows = statement.query([id])?;
    let mut parts = Vec::new();
    while let Some(row) = rows.next()? {
        let mut part = serde_json::Map::new();
        for (i, column) in columns.iter().enumerate() {
            part.insert(column.clone(), to_json(row.get_ref(i)?));
        }
        parts.push(Value::Object(part));
    }
    Ok(Value::Array(parts))
}

fn read_record(db: &Connection, shared: &Shared, key: &str) -> rusqlite::Result<Option<Record>> {
    let mut found = None;
    read_records(db, shared, &shared.key_condition(), key_cells(shared, key)?, |record| found = Some(record))?;
    Ok(found)
}

/// Stores `record` as it is, or deletes the one with `key` (None).
fn write_record(db: &Connection, shared: &Shared, key: &str, record: Option<&Record>) -> rusqlite::Result<()> {
    let id = key_cells(shared, key)?;
    if let Some((table, parent, _)) = shared.parts {
        db.execute(&format!("DELETE FROM {table} WHERE {parent} = ?1"), [&id[0]])?;
    }
    let Some(record) = record else {
        db.execute(&format!("DELETE FROM {} WHERE {}", shared.name, shared.key_condition()), params_from_iter(id))?;
        return Ok(());
    };
    if shared.key.iter().any(|column| !record.contains_key(*column)) || shared.key_of(record) != key {
        return Err(malformed("record"));
    }
    // Only columns this database has: names never come from the other computer.
    let columns: Vec<String> = shared.columns(db)?.into_iter().filter(|column| record.contains_key(column)).collect();
    let marks: Vec<String> = (1..=columns.len()).map(|i| format!("?{i}")).collect();
    let changes: Vec<String> = columns
        .iter()
        .filter(|column| !shared.key.contains(&column.as_str()))
        .map(|column| format!("{column} = excluded.{column}"))
        .collect();
    db.execute(
        &format!(
            "INSERT INTO {} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}",
            shared.name,
            columns.join(", "),
            marks.join(", "),
            shared.key.join(", "),
            changes.join(", ")
        ),
        params_from_iter(cells(&columns.iter().map(|column| &record[column]).collect::<Vec<_>>())?),
    )?;
    if let Some((table, parent, _)) = shared.parts {
        write_parts(db, table, parent, &id[0], record.get(table))?;
    }
    Ok(())
}

fn write_parts(db: &Connection, table: &str, parent: &str, id: &Cell, parts: Option<&Value>) -> rusqlite::Result<()> {
    let names = columns(db, table)?;
    for part in parts.and_then(Value::as_array).ok_or_else(|| malformed("record"))? {
        let part = part.as_object().ok_or_else(|| malformed("record"))?;
        let given: Vec<&String> = names.iter().filter(|name| part.contains_key(*name) && *name != "id" && *name != parent).collect();
        let mut values = vec![Cell::Blob(secure::random_bytes::<16>().to_vec()), id.clone()];
        values.extend(cells(&given.iter().map(|name| &part[*name]).collect::<Vec<_>>())?);
        let marks: Vec<String> = (1..=values.len()).map(|i| format!("?{i}")).collect();
        let listed: String = given.iter().map(|name| format!(", {name}")).collect();
        db.execute(&format!("INSERT INTO {table} (id, {parent}{listed}) VALUES ({})", marks.join(", ")), params_from_iter(values))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Manifests

/// The manifests of the database as it is, kept until it changes: hashing every record takes
/// a moment, and most rounds find nothing new.
#[derive(Default)]
pub struct Cache {
    /// The data's epoch (auth::Session::data_epoch) and the connection's count of changes.
    of: Option<(u64, i64)>,
    manifests: HashMap<&'static str, Arc<Manifest>>,
}

impl Cache {
    /// Runs `work`, which changes only this module's own tables: the manifests stay valid.
    fn beside<T>(&mut self, db: &Connection, work: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let count = || db.query_row("SELECT total_changes()", [], |row| row.get::<_, i64>(0));
        let before = count()?;
        let result = work();
        if let Some((_, counted)) = self.of.as_mut().filter(|(_, counted)| *counted == before) {
            *counted = count()?;
        }
        result
    }

    fn manifest(&mut self, db: &Connection, epoch: u64, shared: &Shared) -> rusqlite::Result<Arc<Manifest>> {
        let now = (epoch, db.query_row("SELECT total_changes()", [], |row| row.get(0))?);
        if self.of != Some(now) {
            self.manifests.clear();
            self.of = Some(now);
        }
        if let Some(manifest) = self.manifests.get(shared.name) {
            return Ok(Arc::clone(manifest));
        }
        let mut manifest = Manifest::new();
        read_records(db, shared, "1", Vec::new(), |record| {
            manifest.insert(shared.key_of(&record), shared.hash(&record));
        })?;
        let manifest = Arc::new(manifest);
        self.manifests.insert(find(shared.name).expect("a shared table").name, Arc::clone(&manifest));
        Ok(manifest)
    }
}

// ---------------------------------------------------------------------------
// Messages

/// One field changed differently on both computers, as the computer that has it sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conflict {
    pub table: String,
    pub key: String,
    /// A column, or `WHOLE_RECORD`.
    pub field: String,
    pub mine: Value,
    pub theirs: Value,
    /// What someone chose: true for `mine`.
    pub keep_mine: Option<bool>,
}

impl Conflict {
    fn seen_from_there(self) -> Self {
        Self { mine: self.theirs, theirs: self.mine, keep_mine: self.keep_mine.map(|mine| !mine), ..self }
    }

    fn same_as(&self, other: &Self) -> bool {
        (&self.table, &self.key, &self.field, &self.mine, &self.theirs)
            == (&other.table, &other.key, &other.field, &other.mine, &other.theirs)
    }
}

/// What the leader asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase")]
pub enum Request {
    /// The state of every table.
    Digests,
    /// The records of a table, by key, after `after`.
    Manifest { table: String, after: Option<String> },
    /// Those records; as many as fit, in this order.
    Records { table: String, keys: Vec<String> },
    Apply { table: String, changes: Vec<Change> },
    /// The end of a pass: the conflicts left, and the new mark if the common versions moved.
    Finish { mark: Option<String>, conflicts: Vec<Conflict> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "camelCase")]
pub enum Reply {
    Digests { mark: Option<String>, digests: BTreeMap<String, String>, chosen: Vec<Conflict> },
    Manifest { entries: Vec<(String, String)>, more: bool },
    Records { records: Vec<Record> },
    Applied { changed: usize },
    Finished,
    /// Not shared (any more), or it could not be done.
    Refused,
}

/// A record to store (or, None, delete) if it still is what the leader merged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    key: String,
    expected: Option<String>,
    record: Option<Record>,
}

// ---------------------------------------------------------------------------
// The answering side

/// Answers the leader `peer`, which this computer has accepted (the caller checks).
pub fn answer(db: &Connection, epoch: u64, cache: &mut Cache, peer: &[u8], request: Request) -> rusqlite::Result<Reply> {
    let table = |name: &str| find(name).ok_or_else(|| malformed("table"));
    Ok(match request {
        Request::Digests => {
            let mut digests = BTreeMap::new();
            for shared in SHARED {
                digests.insert(shared.name.to_owned(), hash(&*cache.manifest(db, epoch, shared)?));
            }
            let chosen = conflicts(db, peer)?.into_iter().filter(|conflict| conflict.keep_mine.is_some()).collect();
            Reply::Digests { mark: mark(db, peer)?, digests, chosen }
        }
        Request::Manifest { table: name, after } => {
            let manifest = cache.manifest(db, epoch, table(&name)?)?;
            let mut rest = manifest.iter().filter(|(key, _)| after.as_ref().is_none_or(|after| *key > after));
            let entries = rest.by_ref().take(MANIFEST_PAGE).map(|(key, hash)| (key.clone(), hash.clone())).collect();
            Reply::Manifest { entries, more: rest.next().is_some() }
        }
        Request::Records { table: name, keys } => {
            let shared = table(&name)?;
            let (mut records, mut size) = (Vec::new(), 0);
            for key in keys {
                let Some(record) = read_record(db, shared, &key)? else { continue };
                size += json_size(&record);
                if size > MAX_MESSAGE && !records.is_empty() {
                    break;
                }
                records.push(record);
            }
            Reply::Records { records }
        }
        Request::Apply { table: name, changes } => Reply::Applied { changed: apply(db, table(&name)?, &changes)? },
        Request::Finish { mark, conflicts } => cache.beside(db, || {
            let tx = db.unchecked_transaction()?;
            store_conflicts(&tx, peer, conflicts)?;
            if let Some(mark) = mark {
                set_mark(&tx, peer, &mark)?;
            }
            finished(&tx, peer)?;
            tx.commit()?;
            Ok(Reply::Finished)
        })?,
    })
}

fn json_size(value: &impl Serialize) -> usize {
    serde_json::to_vec(value).map_or(0, |json| json.len())
}

/// Applies the changes whose record is still as expected; returns how many. One that this
/// database refuses (e.g. a duplicate of a unique value) is skipped: the next round tries again.
fn apply(db: &Connection, shared: &Shared, changes: &[Change]) -> rusqlite::Result<usize> {
    let tx = db.unchecked_transaction()?;
    let mut changed = 0;
    // Deletions first: a patient whose code was corrected comes back under a new id.
    let (deleted, stored): (Vec<_>, Vec<_>) = changes.iter().partition(|change| change.record.is_none());
    for change in deleted.into_iter().chain(stored) {
        let current = read_record(&tx, shared, &change.key)?.map(|record| shared.hash(&record));
        if current != change.expected || (shared.add_only && current.is_some()) {
            continue;
        }
        tx.execute_batch("SAVEPOINT lan_change")?;
        match write_record(&tx, shared, &change.key, change.record.as_ref()) {
            Ok(()) => changed += 1,
            Err(e) => {
                eprintln!("LAN sync: a record of {} was not stored: {e}", shared.name);
                tx.execute_batch("ROLLBACK TO lan_change")?;
            }
        }
        tx.execute_batch("RELEASE lan_change")?;
    }
    if shared.name == "patients" && changed > 0 {
        patients::number_new_files(&tx)?;
    }
    tx.commit()?;
    Ok(changed)
}

// ---------------------------------------------------------------------------
// What is kept about the other computer

fn mark(db: &Connection, peer: &[u8]) -> rusqlite::Result<Option<String>> {
    Ok(db.query_row("SELECT mark FROM lan_shares WHERE installation_id = ?1", [peer], |row| row.get(0)).optional()?.flatten())
}

fn set_mark(db: &Connection, peer: &[u8], mark: &str) -> rusqlite::Result<()> {
    db.execute("UPDATE lan_shares SET mark = ?2 WHERE installation_id = ?1", params![peer, mark])?;
    Ok(())
}

fn finished(db: &Connection, peer: &[u8]) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE lan_shares SET last_synced_at = ?2 WHERE installation_id = ?1 AND last_synced_at <= ?2 - ?3",
        params![peer, clock::now_unix(), LAST_SYNCED_STEP],
    )?;
    Ok(())
}

pub fn conflicts(db: &Connection, peer: &[u8]) -> rusqlite::Result<Vec<Conflict>> {
    let mut statement = db.prepare_cached(
        "SELECT table_name, row_key, field, mine, theirs, keep_mine FROM lan_conflicts
         WHERE installation_id = ?1 ORDER BY table_name, row_key, field",
    )?;
    let rows = statement.query_map([peer], |row| {
        let value = |i| Ok::<_, rusqlite::Error>(serde_json::from_str(&row.get::<_, String>(i)?).unwrap_or(Value::Null));
        Ok(Conflict {
            table: row.get(0)?,
            key: row.get(1)?,
            field: row.get(2)?,
            mine: value(3)?,
            theirs: value(4)?,
            keep_mine: row.get(5)?,
        })
    })?;
    rows.collect()
}

/// Replaces the conflicts with `peer`. A choice made for one that is still the same stays.
fn store_conflicts(db: &Connection, peer: &[u8], mut new: Vec<Conflict>) -> rusqlite::Result<()> {
    let old = conflicts(db, peer)?;
    for conflict in &mut new {
        let before = old.iter().find(|old| old.same_as(conflict)).and_then(|old| old.keep_mine);
        conflict.keep_mine = conflict.keep_mine.or(before);
    }
    new.sort_by(|a, b| (&a.table, &a.key, &a.field).cmp(&(&b.table, &b.key, &b.field)));
    if new == old {
        return Ok(());
    }
    db.execute("DELETE FROM lan_conflicts WHERE installation_id = ?1", [peer])?;
    for conflict in new {
        db.execute(
            "INSERT INTO lan_conflicts (installation_id, table_name, row_key, field, mine, theirs, keep_mine)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                peer,
                conflict.table,
                conflict.key,
                conflict.field,
                conflict.mine.to_string(),
                conflict.theirs.to_string(),
                conflict.keep_mine
            ],
        )?;
    }
    Ok(())
}

fn base_manifest(db: &Connection, peer: &[u8], table: &str) -> rusqlite::Result<Manifest> {
    let mut statement =
        db.prepare_cached("SELECT row_key, hash FROM lan_base WHERE installation_id = ?1 AND table_name = ?2")?;
    let rows = statement.query_map(params![peer, table], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect()
}

fn base_record(db: &Connection, peer: &[u8], table: &str, key: &str) -> rusqlite::Result<Option<Record>> {
    let data: Option<String> = db
        .query_row(
            "SELECT data FROM lan_base WHERE installation_id = ?1 AND table_name = ?2 AND row_key = ?3",
            params![peer, table, key],
            |row| row.get(0),
        )
        .optional()?;
    data.map(|data| serde_json::from_str(&data).map_err(|_| malformed("common version"))).transpose()
}

fn set_base(db: &Connection, peer: &[u8], shared: &Shared, key: &str, record: Option<&Record>) -> rusqlite::Result<()> {
    match record {
        Some(record) => db.execute(
            "INSERT INTO lan_base (installation_id, table_name, row_key, hash, data) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT DO UPDATE SET hash = excluded.hash, data = excluded.data",
            params![peer, shared.name, key, shared.hash(record), json!(record).to_string()],
        )?,
        None => db.execute(
            "DELETE FROM lan_base WHERE installation_id = ?1 AND table_name = ?2 AND row_key = ?3",
            params![peer, shared.name, key],
        )?,
    };
    Ok(())
}

// ---------------------------------------------------------------------------
// Merging one record

/// What becomes of a record on each side.
#[derive(Debug, PartialEq)]
struct Merged {
    mine: Option<Record>,
    theirs: Option<Record>,
    conflicts: Vec<Conflict>,
}

struct Merge<'a> {
    shared: &'a Shared,
    key: &'a str,
    base: Option<&'a Record>,
    /// Choices made on either side, as seen from here.
    chosen: &'a [Conflict],
}

impl Merge<'_> {
    fn conflict(&self, field: &str, mine: Value, theirs: Value) -> Conflict {
        let conflict =
            Conflict { table: self.shared.name.into(), key: self.key.into(), field: field.into(), mine, theirs, keep_mine: None };
        // A choice counts only for the very values it was made between.
        let keep_mine = self.chosen.iter().find(|chosen| chosen.same_as(&conflict)).and_then(|chosen| chosen.keep_mine);
        Conflict { keep_mine, ..conflict }
    }

    /// `needed`: the record must not go, as others refer to it.
    fn run(&self, mine: Option<Record>, theirs: Option<Record>, needed: bool) -> Merged {
        match (mine, theirs) {
            (Some(mine), Some(theirs)) => self.fields(mine, theirs),
            (None, None) => Merged { mine: None, theirs: None, conflicts: Vec::new() },
            (mine, theirs) => self.one_missing(mine, theirs, needed),
        }
    }

    fn one_missing(&self, mine: Option<Record>, theirs: Option<Record>, needed: bool) -> Merged {
        let here = mine.is_some();
        let left = mine.or(theirs).expect("one side has it");
        let left_hash = self.shared.hash(&left);
        let both = |record: Option<Record>| Merged { mine: record.clone(), theirs: record, conflicts: Vec::new() };
        let Some(base) = self.base.filter(|_| !self.shared.add_only) else {
            return both(Some(left)); // New there or here, or nothing is known: added.
        };
        if self.shared.hash(base) == left_hash && !needed {
            return both(None); // Deleted on one side, not touched on the other.
        }
        let left_mark = json!(left_hash);
        let (mine, theirs) = if here { (left_mark, Value::Null) } else { (Value::Null, left_mark) };
        let conflict = self.conflict(WHOLE_RECORD, mine, theirs);
        match conflict.keep_mine {
            Some(keep_mine) => both((keep_mine == here).then_some(left)),
            None if here => Merged { mine: Some(left), theirs: None, conflicts: vec![conflict] },
            None => Merged { mine: None, theirs: Some(left), conflicts: vec![conflict] },
        }
    }

    fn fields(&self, mine: Record, theirs: Record) -> Merged {
        let mut conflicts = Vec::new();
        let (mut new_mine, mut new_theirs) = (mine.clone(), theirs.clone());
        // Never merged before, and the server syncs it too: its rule, the latest change, applies.
        let latest = (self.base.is_none() && SYNCED_TABLES.contains(&self.shared.name))
            .then(|| if time(&mine) >= time(&theirs) { &mine } else { &theirs });
        for (column, my_value) in self.shared.compared(&mine) {
            let Some(their_value) = theirs.get(column) else { continue };
            if my_value == their_value {
                continue;
            }
            let base = self.base.and_then(|base| base.get(column));
            let value = if let Some(latest) = latest {
                &latest[column]
            } else if base == Some(their_value) {
                my_value
            } else if base == Some(my_value) {
                their_value
            } else if let (true, Some(a), Some(b)) = (ENDED_COLUMNS.contains(&column), my_value.as_i64(), their_value.as_i64()) {
                if a <= b { my_value } else { their_value }
            } else {
                let conflict = self.conflict(column, my_value.clone(), their_value.clone());
                match conflict.keep_mine {
                    Some(true) => my_value,
                    Some(false) => their_value,
                    None => {
                        conflicts.push(conflict);
                        continue;
                    }
                }
            };
            new_mine.insert(column.to_owned(), value.clone());
            new_theirs.insert(column.to_owned(), value.clone());
        }
        self.carry(&mut new_mine, &mine, &theirs);
        self.carry(&mut new_theirs, &theirs, &mine);
        Merged { mine: Some(new_mine), theirs: Some(new_theirs), conflicts }
    }

    /// Sets the carried columns of `new`, which was `old` and took fields from `other`.
    fn carry(&self, new: &mut Record, old: &Record, other: &Record) {
        let content = self.shared.hash(new);
        if content == self.shared.hash(old) {
            return;
        }
        let same_as_other = content == self.shared.hash(other);
        for (column, value) in other {
            if !self.shared.is_carried(column) {
                continue;
            }
            let own = old.get(column).unwrap_or(&Value::Null);
            let value = match column.as_str() {
                _ if same_as_other && column != "created_at" && !self.shared.carried.contains(&column.as_str()) => value.clone(),
                // Newer than both, so the server takes it.
                "updated_at" => json!(time(old).max(time(other)) + 1),
                "sync_state" if own == SYNC_NEW && value == SYNC_NEW => json!(SYNC_NEW),
                "sync_state" => json!(SYNC_CHANGED),
                "rejected_reason" => json!(""),
                "existing_id" => Value::Null,
                _ if own.is_null() || own == "" || *own == json!({ "b": "" }) => value.clone(),
                _ => own.clone(),
            };
            new.insert(column.clone(), value);
        }
    }

    /// The common version once both sides are `mine` and `theirs`: a field that differs keeps the old one.
    fn common(&self, mine: &Record, theirs: &Record) -> Record {
        let mut common = mine.clone();
        common.retain(|column, value| self.shared.is_carried(column) || theirs.get(column) == Some(value));
        for (column, value) in self.base.into_iter().flatten() {
            common.entry(column.clone()).or_insert_with(|| value.clone());
        }
        common
    }
}

fn time(record: &Record) -> i64 {
    record.get("updated_at").and_then(Value::as_i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// The leading side

#[derive(Debug)]
pub enum Stop {
    /// The channel ended, or the other computer refused.
    Peer(String),
    /// The session ended or its data was replaced meanwhile, or it is not shared any more.
    Session,
    Database(rusqlite::Error),
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Stop::Peer(why) => write!(f, "the other computer: {why}"),
            Stop::Session => write!(f, "the session or the sharing ended"),
            Stop::Database(e) => write!(f, "{e}"),
        }
    }
}

impl From<rusqlite::Error> for Stop {
    fn from(e: rusqlite::Error) -> Self {
        Stop::Database(e)
    }
}

/// The open database, taken only for a moment at a time so the app goes on meanwhile.
pub trait Database {
    /// Runs `work` with the database and its epoch.
    fn with<T>(&self, work: impl FnOnce(&Connection, u64) -> rusqlite::Result<T>) -> Result<T, Stop>;
}

/// Leads a round with `peer`, which both sides have accepted. `call` asks the other computer.
/// Returns how many records changed here.
pub fn lead(
    db: &impl Database,
    cache: &mut Cache,
    peer: &[u8],
    call: &dyn Fn(Request) -> Result<Reply, Stop>,
) -> Result<usize, Stop> {
    let mut here = 0;
    for _ in 0..MAX_PASSES {
        let pass = Pass { db, peer, call }.run(cache)?;
        here += pass.changed_here;
        if pass.changed_here + pass.changed_there == 0 {
            break;
        }
    }
    Ok(here)
}

struct Pass<'a, D: Database> {
    db: &'a D,
    peer: &'a [u8],
    call: &'a dyn Fn(Request) -> Result<Reply, Stop>,
}

#[derive(Default)]
struct Outcome {
    changed_here: usize,
    changed_there: usize,
    conflicts: Vec<Conflict>,
    /// New common versions: (table, key, record).
    common: Vec<(&'static Shared, String, Option<Record>)>,
}

fn unexpected<T>(reply: Reply) -> Result<T, Stop> {
    Err(Stop::Peer(match reply {
        Reply::Refused => "refused".into(),
        _ => "unexpected answer".into(),
    }))
}

impl<D: Database> Pass<'_, D> {
    fn run(&self, cache: &mut Cache) -> Result<Outcome, Stop> {
        let (their_mark, digests, chosen_there) = match (self.call)(Request::Digests)? {
            Reply::Digests { mark, digests, chosen } => (mark, digests, chosen),
            other => return unexpected(other),
        };
        let mut chosen: Vec<Conflict> = chosen_there.into_iter().map(Conflict::seen_from_there).collect();
        self.db.with(|db, _| {
            if mark(db, self.peer)? != their_mark {
                // One of the databases was cleared or restored: nothing is known to be common.
                db.execute("DELETE FROM lan_base WHERE installation_id = ?1", [self.peer])?;
            }
            chosen.extend(conflicts(db, self.peer)?.into_iter().filter(|conflict| conflict.keep_mine.is_some()));
            Ok(())
        })?;

        let mut outcome = Outcome::default();
        for shared in SHARED {
            let digest = digests.get(shared.name).ok_or_else(|| Stop::Peer("a table is missing".into()))?;
            self.table(cache, shared, digest, &chosen, &mut outcome)?;
        }

        let new_mark = (!outcome.common.is_empty()).then(|| hex::encode(secure::random_bytes::<16>()));
        let conflicts_there = outcome.conflicts.iter().cloned().map(Conflict::seen_from_there).collect();
        match (self.call)(Request::Finish { mark: new_mark.clone(), conflicts: conflicts_there })? {
            Reply::Finished => {}
            other => return unexpected(other),
        }
        let conflicts = std::mem::take(&mut outcome.conflicts);
        self.db.with(|db, _| {
            cache.beside(db, || {
                let tx = db.unchecked_transaction()?;
                for (shared, key, record) in &outcome.common {
                    set_base(&tx, self.peer, shared, key, record.as_ref())?;
                }
                store_conflicts(&tx, self.peer, conflicts)?;
                if let Some(mark) = &new_mark {
                    set_mark(&tx, self.peer, mark)?;
                }
                finished(&tx, self.peer)?;
                tx.commit()
            })
        })?;
        Ok(outcome)
    }

    fn table(
        &self,
        cache: &mut Cache,
        shared: &'static Shared,
        digest: &str,
        chosen: &[Conflict],
        outcome: &mut Outcome,
    ) -> Result<(), Stop> {
        let (mine, base) =
            self.db.with(|db, epoch| Ok((cache.manifest(db, epoch, shared)?, base_manifest(db, self.peer, shared.name)?)))?;
        let theirs = if hash(&*mine) == digest { Arc::clone(&mine) } else { Arc::new(self.their_manifest(shared)?) };

        let keys: BTreeSet<&String> = mine.keys().chain(theirs.keys()).chain(base.keys()).collect();
        let (mut settled, mut differing) = (Vec::new(), Vec::new());
        for key in keys {
            let (my_hash, their_hash) = (mine.get(key), theirs.get(key));
            if my_hash != their_hash {
                differing.push(key.clone());
            } else if my_hash != base.get(key) {
                settled.push(key);
            }
        }
        // Tables only added to need no common version: nothing there is changed or deleted.
        if !shared.add_only {
            self.db.with(|db, _| {
                for key in settled {
                    let record = read_record(db, shared, key)?;
                    // Changed since the manifest was made: the next round sees it.
                    if record.as_ref().map(|record| shared.hash(record)).as_ref() == mine.get(key) {
                        outcome.common.push((shared, key.clone(), record));
                    }
                }
                Ok(())
            })?;
        }

        let wanted = differing.iter().filter(|key| theirs.contains_key(*key)).cloned().collect();
        let mut records = self.their_records(shared, wanted)?;
        let mut changes = Vec::new();
        self.db.with(|db, _| {
            let mut here = Vec::new();
            for key in &differing {
                let my_record = read_record(db, shared, key)?;
                let their_record = records.remove(key);
                let their_hash = their_record.as_ref().map(|record| shared.hash(record));
                if my_record.as_ref().map(|record| shared.hash(record)).as_ref() != mine.get(key) || their_hash.as_ref() != theirs.get(key) {
                    continue; // Changed on either side since the manifests were made: the next round sees it.
                }
                let base = base_record(db, self.peer, shared.name, key)?;
                let merge = Merge { shared, key, base: base.as_ref(), chosen };
                let needed = is_needed(db, shared, key)?;
                if let (Some(my_record), Some(their_record)) = (&my_record, &their_record) {
                    let common = merge.common(my_record, their_record);
                    if base.as_ref().is_none_or(|base| shared.hash(base) != shared.hash(&common)) {
                        outcome.common.push((shared, key.clone(), Some(common)));
                    }
                }
                let merged = merge.run(my_record.clone(), their_record.clone(), needed);
                let my_hash = mine.get(key).cloned();
                if merged.mine.as_ref().map(|record| shared.hash(record)) != my_hash {
                    here.push(Change { key: key.clone(), expected: my_hash, record: merged.mine });
                }
                if merged.theirs.as_ref().map(|record| shared.hash(record)) != their_hash {
                    changes.push(Change { key: key.clone(), expected: their_hash, record: merged.theirs });
                }
                outcome.conflicts.extend(merged.conflicts);
            }
            outcome.changed_here += apply(db, shared, &here)?;
            Ok(())
        })?;
        outcome.changed_there += self.send(shared, changes)?;
        Ok(())
    }

    fn their_manifest(&self, shared: &Shared) -> Result<Manifest, Stop> {
        let mut manifest = Manifest::new();
        loop {
            let after = manifest.last_key_value().map(|(key, _)| key.clone());
            match (self.call)(Request::Manifest { table: shared.name.into(), after })? {
                Reply::Manifest { entries, more } => {
                    let done = !more || entries.is_empty();
                    manifest.extend(entries);
                    if done {
                        return Ok(manifest);
                    }
                }
                other => return unexpected(other),
            }
        }
    }

    fn their_records(&self, shared: &Shared, mut keys: Vec<String>) -> Result<HashMap<String, Record>, Stop> {
        let mut found = HashMap::new();
        while !keys.is_empty() {
            let page = keys[..keys.len().min(MANIFEST_PAGE)].to_vec();
            let records = match (self.call)(Request::Records { table: shared.name.into(), keys: page.clone() })? {
                Reply::Records { records } => records,
                other => return unexpected(other),
            };
            let mut last = None;
            for record in records {
                if shared.key.iter().any(|column| !record.contains_key(*column)) {
                    return Err(Stop::Peer("invalid record".into()));
                }
                let key = shared.key_of(&record);
                last = page.iter().position(|asked| *asked == key).or(last);
                found.insert(key, record);
            }
            // The answer stops where it is full; one that brings nothing has nothing for the whole page.
            keys.drain(..last.map_or(page.len(), |last| last + 1));
        }
        Ok(found)
    }

    fn send(&self, shared: &Shared, changes: Vec<Change>) -> Result<usize, Stop> {
        let (mut changed, mut batch, mut size) = (0, Vec::new(), 0);
        let flush = |batch: Vec<Change>| match (self.call)(Request::Apply { table: shared.name.into(), changes: batch })? {
            Reply::Applied { changed } => Ok(changed),
            other => unexpected(other),
        };
        // Deletions first, as in `apply`: they may go in an earlier message.
        let (deleted, stored): (Vec<_>, Vec<_>) = changes.into_iter().partition(|change| change.record.is_none());
        for change in deleted.into_iter().chain(stored) {
            let change_size = json_size(&change);
            if size + change_size > MAX_MESSAGE && !batch.is_empty() {
                changed += flush(std::mem::take(&mut batch))?;
                size = 0;
            }
            size += change_size;
            batch.push(change);
        }
        if !batch.is_empty() {
            changed += flush(batch)?;
        }
        Ok(changed)
    }
}

/// Whether other records still name this one (`Shared::needed_by`). The tables they are in were
/// merged before, so what the other computer has counts too.
fn is_needed(db: &Connection, shared: &Shared, key: &str) -> rusqlite::Result<bool> {
    let Some((table, column)) = shared.needed_by else { return Ok(false) };
    db.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE {column} = ?1)"),
        [&key_cells(shared, key)?[0]],
        |row| row.get(0),
    )
}

#[cfg(test)]
#[path = "lan_sync_tests.rs"]
pub mod tests;
