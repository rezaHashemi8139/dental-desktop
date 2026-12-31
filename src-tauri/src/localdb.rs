//! The encrypted local database (SQLCipher). Patient data, the users of this
//! installation with their roles, and their working hours live here.

use std::io::Read as _;
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

pub const DATABASE_FILE: &str = "clinic.db";

/// The first bytes of an unencrypted SQLite file. An encrypted file starts with random bytes.
const PLAIN_SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
/// Every SQLite page size is a multiple of this, and the file is made of whole pages.
const MIN_PAGE_SIZE: u64 = 512;

/// Checks, without the key, that the database file looks usable: present,
/// readable, made of whole pages, and encrypted. Only opening it with the key
/// (at login) proves it fully.
pub fn check_file(path: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len == 0 || len % MIN_PAGE_SIZE != 0 {
        return Err(format!("{} has an invalid size ({len} bytes)", path.display()));
    }
    let mut header = [0u8; 16];
    file.read_exact(&mut header).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if &header == PLAIN_SQLITE_HEADER {
        return Err(format!("{} is not encrypted", path.display()));
    }
    Ok(())
}

/// The built-in roles (roles.rs): the manager may do everything and the owner starts
/// as one; every other new user gets the staff role.
pub const ROLE_MANAGER: &str = "manager";
pub const ROLE_STAFF: &str = "staff";

fn key_pragma(key: &[u8; 32]) -> String {
    // A raw 256-bit key in hex: SQLCipher skips its own key derivation.
    format!("x'{}'", hex::encode(key))
}

pub fn apply_key(conn: &Connection, key: &[u8; 32]) -> rusqlite::Result<()> {
    conn.pragma_update(None, "key", key_pragma(key))?;
    // SQLCipher only notices a wrong key when the database is first read.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get::<_, i64>(0))?;
    Ok(())
}

/// Opens an existing database. Fails if `key` is wrong.
pub fn open(path: &Path, key: &[u8; 32]) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    apply_key(&conn, key)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Whether `key` is the key of the database at `path`. When that cannot be told (a failing disk, a file held
/// by another program), it is an error: never taken for a wrong key.
pub fn key_fits(path: &Path, key: &[u8; 32]) -> rusqlite::Result<bool> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    match apply_key(&conn, key) {
        Ok(()) => Ok(true),
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::NotADatabase) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Creates a new database encrypted with `key`.
pub fn create(path: &Path, key: &[u8; 32]) -> rusqlite::Result<Connection> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let conn = Connection::open(path)?;
    apply_key(&conn, key)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Re-encrypts the whole database with `new_key`.
pub fn rekey(conn: &Connection, new_key: &[u8; 32]) -> rusqlite::Result<()> {
    conn.pragma_update(None, "rekey", key_pragma(new_key))
}

/// Runs `work` with the database at `path` attached as `name`, encrypted with
/// `key`, and always detaches it afterwards. The file must exist: a connection made
/// by `open` never creates one, attached files included.
fn with_attached<T>(
    conn: &Connection,
    path: &Path,
    name: &str,
    key: &[u8; 32],
    work: impl FnOnce() -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute(&format!("ATTACH DATABASE ?1 AS {name} KEY ?2"), params![path.to_string_lossy(), key_pragma(key)])?;
    let result = work();
    let detached = conn.execute(&format!("DETACH DATABASE {name}"), []);
    let value = result?;
    detached?;
    Ok(value)
}

/// Writes a copy of the open database to a new file at `path`, encrypted with `key`.
pub fn export_copy(conn: &Connection, path: &Path, key: &[u8; 32]) -> rusqlite::Result<()> {
    // An empty file is an empty database (see with_attached).
    std::fs::File::create_new(path).map_err(|e| {
        let details = format!("cannot create {}: {e}", path.display());
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN), Some(details))
    })?;
    with_attached(conn, path, "copy", key, || {
        conn.query_row("SELECT sqlcipher_export('copy')", [], |_| Ok(()))?;
        // sqlcipher_export copies tables and data, not the schema version.
        let version = schema_version(conn, "main")?;
        conn.pragma_update(Some("copy"), "user_version", version)
    })
}

/// Replaces everything in the open database with the contents of the database
/// at `path` (encrypted with `key`, already migrated). Runs in one transaction:
/// if anything fails, the open database is left as it was.
pub fn replace_contents(conn: &Connection, path: &Path, key: &[u8; 32]) -> rusqlite::Result<()> {
    with_attached(conn, path, "source", key, || {
        let tx = conn.unchecked_transaction()?;
        let objects: Vec<(String, String)> = {
            let mut statement = tx.prepare(
                "SELECT type, name FROM main.sqlite_master
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'",
            )?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // Indexes and triggers go with their tables.
        for (kind, name) in &objects {
            tx.execute_batch(&format!("DROP {kind} main.\"{}\"", name.replace('"', "\"\"")))?;
        }
        tx.query_row("SELECT sqlcipher_export('main', 'source')", [], |_| Ok(()))?;
        let version = schema_version(&tx, "source")?;
        tx.pragma_update(Some("main"), "user_version", version)?;
        tx.commit()
    })
}

/// Adds the rows of the database at `path` (encrypted with `key`, already
/// migrated) to the open database. A row whose primary key (or another unique
/// value) is already here is skipped: what this database has wins. Runs in one
/// transaction: if anything fails, the open database is left as it was.
///
/// Rows are matched by primary key, so every table must use globally unique ids
/// (like the server's random user ids), never local counters.
pub fn merge_contents(conn: &Connection, path: &Path, key: &[u8; 32]) -> rusqlite::Result<()> {
    with_attached(conn, path, "source", key, || {
        let tx = conn.unchecked_transaction()?;
        // Rows that refer to each other may arrive in any order.
        tx.pragma_update(None, "defer_foreign_keys", true)?;
        for table in table_names(&tx, "source")? {
            // Only the columns both sides have (both are at the latest schema version anyway).
            let here = column_names(&tx, "main", &table)?;
            let columns: Vec<String> =
                column_names(&tx, "source", &table)?.into_iter().filter(|c| here.contains(c)).map(|c| quote(&c)).collect();
            if columns.is_empty() {
                continue;
            }
            let columns = columns.join(", ");
            let table = quote(&table);
            tx.execute(&format!("INSERT OR IGNORE INTO main.{table} ({columns}) SELECT {columns} FROM source.{table}"), [])?;
        }
        tx.commit()
    })
}

/// An SQL identifier in double quotes.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The tables of `schema` ("main" or an attached database), without SQLite's own.
fn table_names(conn: &Connection, schema: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare(&format!(
        "SELECT name FROM {schema}.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'"
    ))?;
    let rows = statement.query_map([], |row| row.get(0))?;
    rows.collect()
}

/// The columns of `table` in `schema`; empty if there is no such table.
fn column_names(conn: &Connection, schema: &str, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1, ?2)")?;
    let rows = statement.query_map([table, schema], |row| row.get(0))?;
    rows.collect()
}

/// Deletes every row of every table, keeping the schema and its version. Runs in
/// one transaction: if anything fails, nothing is deleted.
pub fn clear_contents(conn: &Connection) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    // Tables that refer to each other may be emptied in any order.
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    for table in table_names(&tx, "main")? {
        tx.execute(&format!("DELETE FROM main.{}", quote(&table)), [])?;
    }
    tx.commit()
}

/// Rebuilds the database file without its free pages, so deleted data no longer
/// takes up space in it.
pub fn compact(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("VACUUM")
}

/// One schema change: SQL, or Rust code for what SQL cannot do alone.
enum Migration {
    Sql(&'static str),
    Code(fn(&Connection) -> rusqlite::Result<()>),
}

/// Schema changes, applied in order. PRAGMA user_version holds how many have run.
/// Every primary key must be globally unique (random ids, never local counters),
/// so a backup can be merged into another clinic database (`merge_contents`).
const MIGRATIONS: &[Migration] = &[
    // 1: users of this installation. Roles are kept only here, never on the server.
    Migration::Sql("CREATE TABLE users (
        id            BLOB PRIMARY KEY,   -- server user id (16 bytes)
        username      TEXT NOT NULL,
        full_name     TEXT NOT NULL DEFAULT '',
        role          TEXT NOT NULL,
        created_at    INTEGER NOT NULL,   -- unix seconds
        last_login_at INTEGER
    );"),
    // 2: patients and treatments, synced with the server (sync.rs), and where pulling stopped.
    // `sync_state` is one of the SYNC_* values below.
    Migration::Sql("CREATE TABLE patients (
        id            BLOB PRIMARY KEY,   -- derived from the identity (patients::patient_id), 16 bytes
        identity_type TEXT NOT NULL,      -- 'national' or 'foreign'
        identity      TEXT NOT NULL,      -- national ID, or a foreign national's FIDA code
        nationality   TEXT NOT NULL,      -- ISO 3166-1 alpha-2, 'IR' for national IDs
        first_name    TEXT NOT NULL,
        last_name     TEXT NOT NULL,
        birth_date    TEXT NOT NULL DEFAULT '',  -- Gregorian YYYY-MM-DD, or ''
        gender        TEXT NOT NULL DEFAULT '',  -- '', 'male' or 'female'
        phone         TEXT NOT NULL DEFAULT '',
        address       TEXT NOT NULL DEFAULT '',
        medical_notes TEXT NOT NULL DEFAULT '',
        created_at    INTEGER NOT NULL,   -- unix milliseconds
        updated_at    INTEGER NOT NULL,   -- unix milliseconds; the latest change wins when syncing
        sync_state    TEXT NOT NULL DEFAULT 'new'
    );
    CREATE UNIQUE INDEX patients_identity ON patients (identity_type, identity);
    CREATE TABLE treatments (
        id           BLOB PRIMARY KEY,    -- random, 16 bytes
        -- Not a foreign key: a pull may bring a treatment a page before its patient.
        patient_id   BLOB NOT NULL,
        performed_by BLOB,                -- server user id of who performed it, if given
        performed_at INTEGER NOT NULL,    -- unix milliseconds
        tooth        TEXT NOT NULL DEFAULT '',
        procedure    TEXT NOT NULL,
        notes        TEXT NOT NULL DEFAULT '',
        created_at   INTEGER NOT NULL,    -- unix milliseconds
        updated_at   INTEGER NOT NULL,    -- unix milliseconds; the latest change wins when syncing
        deleted_at   INTEGER,             -- kept as a tombstone until synced, so the deletion syncs too
        sync_state   TEXT NOT NULL DEFAULT 'new'
    );
    CREATE INDEX treatments_patient ON treatments (patient_id, performed_at);
    CREATE TABLE sync_cursors (
        scope    TEXT PRIMARY KEY,        -- what was pulled, e.g. 'clinic'
        revision INTEGER NOT NULL         -- PullResponse.revision of the last pull
    );"),
    // 3: people are identified by one code (person.rs); identity_type and nationality go.
    Migration::Code(identity_code),
    // 4: when the clinic's users came and left (work_hours.rs). Local only: never sent to the server.
    Migration::Sql("CREATE TABLE work_hours (
        id         BLOB PRIMARY KEY,      -- random, 16 bytes
        user_id    BLOB NOT NULL,         -- server user id (users.id) of who worked
        started_at INTEGER NOT NULL,      -- unix milliseconds: came in
        ended_at   INTEGER,               -- unix milliseconds: left; NULL while still at work
        created_at INTEGER NOT NULL,      -- unix milliseconds
        updated_at INTEGER NOT NULL       -- unix milliseconds
    );
    CREATE INDEX work_hours_user ON work_hours (user_id, started_at);"),
    // 5: a patient's optional email, synced like their phone ('' for none).
    Migration::Sql("ALTER TABLE patients ADD COLUMN email TEXT NOT NULL DEFAULT '';"),
    // 6: notes per day of working hours (work_hours.rs). Local only.
    Migration::Code(work_day_notes),
    // 7: payments received from patients and refunds paid back (payments.rs). Financial: local only.
    Migration::Sql("CREATE TABLE patient_payments (
        id          BLOB PRIMARY KEY,     -- random, 16 bytes
        patient_id  BLOB NOT NULL,        -- patients.id
        kind        TEXT NOT NULL,        -- 'payment' (received) or 'refund' (paid back)
        amount      REAL NOT NULL,        -- stored amount (src/i18n/currency.ts), always positive
        method      TEXT NOT NULL,        -- one of payments::METHODS
        paid_at     INTEGER NOT NULL,     -- unix milliseconds: when it was received or paid back
        reference   TEXT NOT NULL DEFAULT '',  -- tracking code, cheque number...; '' for none
        notes       TEXT NOT NULL DEFAULT '',
        recorded_by BLOB NOT NULL,        -- server user id (users.id) of who recorded it
        created_at  INTEGER NOT NULL,     -- unix milliseconds
        updated_at  INTEGER NOT NULL      -- unix milliseconds
    );
    CREATE INDEX patient_payments_patient ON patient_payments (patient_id, paid_at);"),
    // 8: users' birth dates, for birthdays on the home calendar: a copy of their accounts'
    // on the server, refreshed at every online login (auth.rs). Gregorian YYYY-MM-DD, or ''.
    Migration::Sql("ALTER TABLE users ADD COLUMN birth_date TEXT NOT NULL DEFAULT '';"),
    // 9: users' reminders on days of the home calendar, any number a day (reminders.rs). Local only.
    Migration::Sql("CREATE TABLE reminders (
        id         BLOB PRIMARY KEY,      -- random, 16 bytes
        user_id    BLOB NOT NULL,         -- server user id (users.id) of whose reminder it is
        day        TEXT NOT NULL,         -- local day, Gregorian YYYY-MM-DD
        text       TEXT NOT NULL,
        created_at INTEGER NOT NULL,      -- unix milliseconds
        updated_at INTEGER NOT NULL       -- unix milliseconds
    );
    CREATE INDEX reminders_user_day ON reminders (user_id, day);"),
    // 10: settings of the clinic on this computer, set by a manager (clinic_settings.rs). Local only.
    Migration::Sql("CREATE TABLE clinic_settings (
        key        TEXT PRIMARY KEY,      -- the setting's name, e.g. 'workHoursEnabled'
        value      TEXT NOT NULL,
        updated_at INTEGER NOT NULL       -- unix milliseconds
    );"),
    // 11: patients' medical alerts, synced (medical_alerts.rs): one row per immutable version.
    Migration::Sql("CREATE TABLE medical_alerts (
        id                BLOB PRIMARY KEY,   -- this version, random 16 bytes
        entry_id          BLOB NOT NULL,      -- the alert it is a version of (the first version's id)
        replaces_id       BLOB,               -- the version it changes; NULL for the first
        -- Not a foreign key: a pull may bring an alert a page before its patient.
        patient_id        BLOB NOT NULL,
        category          TEXT NOT NULL,      -- 'allergy', 'medication', 'condition' or 'note'
        severity          TEXT NOT NULL,      -- 'info', 'warning' or 'critical'
        title             TEXT NOT NULL,
        details           TEXT NOT NULL DEFAULT '',
        removed           INTEGER NOT NULL DEFAULT 0,  -- 1: this version removes the alert
        recorded_at       INTEGER NOT NULL,   -- unix milliseconds; the latest version is the current one
        recorded_by       BLOB NOT NULL,      -- server user id of who recorded it, sent with the version;
                                              -- empty for versions pulled (the server tells the admin panel only)
        created_at        INTEGER NOT NULL,   -- unix milliseconds
        updated_at        INTEGER NOT NULL,   -- = recorded_at: a version never changes
        sync_state        TEXT NOT NULL DEFAULT 'new'
    );
    CREATE INDEX medical_alerts_entry ON medical_alerts (entry_id, recorded_at);
    CREATE INDEX medical_alerts_patient ON medical_alerts (patient_id);"),
    // 12: a patient's optional blood type, synced like their gender ('' for none; see patients.rs).
    Migration::Sql("ALTER TABLE patients ADD COLUMN blood_type TEXT NOT NULL DEFAULT '';"),
    // 13: what a patient owes for each treatment (treatment_fees.rs). Financial: local only.
    Migration::Sql("CREATE TABLE treatment_fees (
        treatment_id BLOB PRIMARY KEY,    -- treatments.id: one fee per treatment
        amount       REAL NOT NULL,       -- stored amount (src/i18n/currency.ts), always positive
        recorded_by  BLOB NOT NULL,       -- server user id (users.id) of who set it
        created_at   INTEGER NOT NULL,    -- unix milliseconds
        updated_at   INTEGER NOT NULL     -- unix milliseconds
    );"),
    // 14: which users are doctors, who alone can be picked as having performed a treatment: a
    // copy of their accounts' on the server, refreshed like their birth dates (auth.rs).
    Migration::Sql("ALTER TABLE users ADD COLUMN is_doctor INTEGER NOT NULL DEFAULT 0;"),
    // 15: who recorded each treatment and on which computer, synced (patients.rs, sync.rs).
    // The server keeps the first values it receives and sends them back.
    Migration::Sql("ALTER TABLE treatments ADD COLUMN recorded_by BLOB;  -- server user id; NULL if unknown
    ALTER TABLE treatments ADD COLUMN recorded_installation_id BLOB;      -- set by the server; NULL until pulled
    ALTER TABLE treatments ADD COLUMN recorded_installation_name TEXT NOT NULL DEFAULT '';  -- computer name; '' if unknown"),
    // 16: shared reminders, seen by everyone who logs in here (reminders.rs). Earlier ones stay private.
    Migration::Sql("ALTER TABLE reminders ADD COLUMN private INTEGER NOT NULL DEFAULT 1;"),
    // 17: users a clinic admin added offline, until a sync sends them (member_queue.rs). Local only.
    Migration::Sql("CREATE TABLE pending_members (
        id                 BLOB PRIMARY KEY,      -- random, 16 bytes
        identity           TEXT NOT NULL UNIQUE,  -- identification code, normalized (person.rs)
        full_name          TEXT NOT NULL,
        phone              TEXT NOT NULL,
        email              TEXT NOT NULL,         -- '' for none
        username           TEXT NOT NULL,
        temporary_password TEXT NOT NULL,         -- kept only until sent: the row is deleted then
        is_doctor          INTEGER NOT NULL,
        error              TEXT NOT NULL DEFAULT '',    -- message key of the server's refusal; '' while waiting
        error_params       TEXT NOT NULL DEFAULT '{}',  -- its values, a JSON object
        created_at         INTEGER NOT NULL       -- unix milliseconds
    );"),
    // 18: patients' appointments with this clinic, synced (appointments.rs, sync.rs).
    Migration::Sql("CREATE TABLE appointments (
        id           BLOB PRIMARY KEY,    -- random, 16 bytes
        -- Not a foreign key: a pull may bring an appointment a page before its patient.
        patient_id   BLOB NOT NULL,
        doctor_id    BLOB,                -- server user id of the doctor, if given
        scheduled_at INTEGER NOT NULL,    -- unix milliseconds
        recorded_by  BLOB,                -- server user id of who booked it; NULL if unknown
        created_at   INTEGER NOT NULL,    -- unix milliseconds
        updated_at   INTEGER NOT NULL,    -- unix milliseconds; the latest change wins when syncing
        deleted_at   INTEGER,             -- kept as a tombstone until synced, so the cancellation syncs too
        sync_state   TEXT NOT NULL DEFAULT 'new'
    );
    CREATE INDEX appointments_scheduled ON appointments (scheduled_at);"),
    // 19: users are added without a username or password; they choose both when they
    // sign up, proven with the claim code given to whoever added them (members.rs).
    Migration::Sql("ALTER TABLE pending_members DROP COLUMN username;
    ALTER TABLE pending_members DROP COLUMN temporary_password;
    ALTER TABLE users ADD COLUMN claim_code TEXT NOT NULL DEFAULT '';  -- until they sign up; '' once they have, or if unknown"),
    // 20: no claim codes: a person signs up with the identification code they were added
    // with. Users added offline may carry a birth date (members.rs).
    Migration::Sql("ALTER TABLE users DROP COLUMN claim_code;
    ALTER TABLE pending_members ADD COLUMN birth_date TEXT NOT NULL DEFAULT '';  -- Gregorian YYYY-MM-DD; '' for none"),
    // 21: the roles users.role names, each a set of permissions (roles.rs). Local only.
    Migration::Code(roles_table),
    // 22: staff may edit colleagues who have not registered yet (members.rs).
    Migration::Code(|db| crate::roles::grant_staff(db, crate::roles::EMPLOYEES_EDIT)),
    // 23: a doctor added offline needs a medical council code (member_queue.rs).
    Migration::Sql("ALTER TABLE pending_members ADD COLUMN medical_code TEXT NOT NULL DEFAULT '';  -- '' for none"),
    // 24: a patient's optional landline phone, synced like their phone ('' for none).
    Migration::Sql("ALTER TABLE patients ADD COLUMN landline TEXT NOT NULL DEFAULT '';"),
    // 25: the clinic's own expenses: recurring ones, general purchases, services (expenses.rs). Financial: local only.
    Migration::Sql("CREATE TABLE expense_categories (
        id         BLOB PRIMARY KEY,      -- random, 16 bytes
        section    TEXT NOT NULL,         -- one of expenses::CATEGORY_SECTIONS
        name       TEXT NOT NULL,
        created_at INTEGER NOT NULL,      -- unix milliseconds
        updated_at INTEGER NOT NULL       -- unix milliseconds
    );
    CREATE TABLE recurring_expenses (
        id             BLOB PRIMARY KEY,  -- random, 16 bytes
        name           TEXT NOT NULL,     -- e.g. rent, electricity
        amount         REAL NOT NULL,     -- usual stored amount (src/i18n/currency.ts); 0 if it varies
        interval_unit  TEXT NOT NULL,     -- one of expenses::INTERVAL_UNITS
        interval_count INTEGER NOT NULL,  -- paid every interval_count interval_units
        notes          TEXT NOT NULL DEFAULT '',
        archived_at    INTEGER,           -- unix milliseconds: no longer paid; NULL while in use
        created_at     INTEGER NOT NULL,  -- unix milliseconds
        updated_at     INTEGER NOT NULL   -- unix milliseconds
    );
    CREATE TABLE expenses (
        id           BLOB PRIMARY KEY,    -- random, 16 bytes
        section      TEXT NOT NULL,       -- one of expenses::SECTIONS
        category_id  BLOB,                -- expense_categories.id of the same section, if any
        recurring_id BLOB,                -- recurring_expenses.id, for a payment of a recurring expense
        title        TEXT NOT NULL,
        amount       REAL NOT NULL,       -- stored amount (src/i18n/currency.ts), always positive
        method       TEXT NOT NULL,       -- one of payments::METHODS
        paid_at      INTEGER NOT NULL,    -- unix milliseconds
        reference    TEXT NOT NULL DEFAULT '',  -- tracking code; '' for none
        payee        TEXT NOT NULL DEFAULT '',  -- who was paid, e.g. a repair shop; '' if not given
        notes        TEXT NOT NULL DEFAULT '',
        recorded_by  BLOB NOT NULL,       -- server user id (users.id) of who recorded it
        created_at   INTEGER NOT NULL,    -- unix milliseconds
        updated_at   INTEGER NOT NULL     -- unix milliseconds
    );
    CREATE INDEX expenses_section ON expenses (section, paid_at);
    CREATE INDEX expenses_recurring ON expenses (recurring_id, paid_at);"),
    // 26: suppliers of materials and outside collaborators (labs...), synced (suppliers.rs, sync.rs):
    // their details are shared with every clinic that uses them. Never anything financial.
    Migration::Sql("CREATE TABLE suppliers (
        id              BLOB PRIMARY KEY, -- the same id as on the server, random 16 bytes
        kind            TEXT NOT NULL,    -- one of suppliers::KINDS
        name            TEXT NOT NULL,
        mobile          TEXT NOT NULL DEFAULT '',  -- '09' and 9 digits, or ''
        landline        TEXT NOT NULL DEFAULT '',  -- area code and number, 11 digits, or ''
        address         TEXT NOT NULL DEFAULT '',
        city_id         INTEGER NOT NULL DEFAULT 0,  -- the server's City.id; 0 for none
        archived_at     INTEGER,          -- unix milliseconds: deleted from this clinic's list: hidden, and pushed with deleted_at (suppliers.rs)
        rejected_reason TEXT NOT NULL DEFAULT '',  -- RejectedRecord.reason while sync_state is 'rejected'
        existing_id     BLOB,             -- RejectedRecord.existing_id: the supplier it duplicates
        created_at      INTEGER NOT NULL, -- unix milliseconds
        updated_at      INTEGER NOT NULL, -- unix milliseconds; the latest change wins when syncing
        sync_state      TEXT NOT NULL DEFAULT 'new'
    );
    -- The server's provinces and cities, kept for picking a supplier's city offline (suppliers.rs). Local only.
    CREATE TABLE cities (
        id            INTEGER PRIMARY KEY, -- City.id
        name          TEXT NOT NULL,
        province_id   INTEGER NOT NULL,
        province_name TEXT NOT NULL
    );"),
    // 27: invoices of suppliers, their items, and what was paid on them (invoices.rs), with a log of
    // every change to them. Financial: local only.
    Migration::Sql("CREATE TABLE invoices (
        id          BLOB PRIMARY KEY,     -- random, 16 bytes
        number      INTEGER NOT NULL,     -- shown to users: one more than the highest so far
        section     TEXT NOT NULL,        -- one of invoices::SECTIONS
        supplier_id BLOB NOT NULL,        -- suppliers.id
        issued_at   INTEGER NOT NULL,     -- unix milliseconds
        notes       TEXT NOT NULL DEFAULT '',
        canceled_at INTEGER,              -- unix milliseconds; its items then count for nothing
        recorded_by BLOB NOT NULL,        -- server user id (users.id) of who recorded it
        created_at  INTEGER NOT NULL,     -- unix milliseconds
        updated_at  INTEGER NOT NULL      -- unix milliseconds
    );
    CREATE INDEX invoices_supplier ON invoices (supplier_id, issued_at);
    CREATE INDEX invoices_issued ON invoices (section, issued_at);
    CREATE TABLE invoice_items (
        id         BLOB PRIMARY KEY,      -- random, 16 bytes
        invoice_id BLOB NOT NULL,         -- invoices.id
        position   INTEGER NOT NULL,      -- order on the invoice, from 0
        name       TEXT NOT NULL,
        unit       TEXT NOT NULL DEFAULT '',  -- e.g. piece, box, kg; '' if not given
        quantity   REAL NOT NULL,
        unit_price REAL NOT NULL          -- stored amount (src/i18n/currency.ts); the item's total is computed
    );
    CREATE INDEX invoice_items_invoice ON invoice_items (invoice_id, position);
    CREATE TABLE invoice_payments (
        id          BLOB PRIMARY KEY,     -- random, 16 bytes
        invoice_id  BLOB NOT NULL,        -- invoices.id
        amount      REAL NOT NULL,        -- stored amount (src/i18n/currency.ts), always positive
        method      TEXT NOT NULL,        -- one of payments::METHODS
        paid_at     INTEGER NOT NULL,     -- unix milliseconds
        reference   TEXT NOT NULL DEFAULT '',  -- tracking code; '' for none
        notes       TEXT NOT NULL DEFAULT '',  -- what it was for
        recorded_by BLOB NOT NULL,        -- server user id (users.id) of who recorded it
        created_at  INTEGER NOT NULL,     -- unix milliseconds
        updated_at  INTEGER NOT NULL      -- unix milliseconds
    );
    CREATE INDEX invoice_payments_invoice ON invoice_payments (invoice_id, paid_at);
    CREATE TABLE invoice_log (
        id          BLOB PRIMARY KEY,     -- random, 16 bytes
        invoice_id  BLOB NOT NULL,        -- the invoice it is about
        entity      TEXT NOT NULL,        -- 'invoice' or 'payment'
        entity_id   BLOB NOT NULL,        -- invoices.id or invoice_payments.id
        action      TEXT NOT NULL,        -- one of invoices::LOG_ACTIONS
        data        TEXT NOT NULL,        -- JSON: the record after the change; before it for a deletion
        recorded_by BLOB NOT NULL,        -- server user id (users.id) of who made the change
        recorded_at INTEGER NOT NULL      -- unix milliseconds
    );
    CREATE INDEX invoice_log_invoice ON invoice_log (invoice_id, recorded_at);"),
    // 28: the clinic's own notes on a supplier. Local only: never sent (suppliers.rs).
    Migration::Sql("ALTER TABLE suppliers ADD COLUMN notes TEXT NOT NULL DEFAULT '';"),
    // 29: expenses are no longer split into sections: recurring payments, purchases and services all
    // become running costs, keeping their titles; categories of the same name merge. Invoices are no
    // longer split either.
    Migration::Sql("UPDATE expenses SET category_id = (
        SELECT keep.id FROM expense_categories c JOIN expense_categories keep ON keep.name = c.name
        WHERE c.id = expenses.category_id ORDER BY keep.rowid LIMIT 1)
    WHERE category_id IS NOT NULL;
    DELETE FROM expense_categories WHERE rowid NOT IN (SELECT min(rowid) FROM expense_categories GROUP BY name);
    ALTER TABLE expense_categories DROP COLUMN section;
    DROP INDEX expenses_section;
    DROP INDEX expenses_recurring;
    ALTER TABLE expenses DROP COLUMN section;
    ALTER TABLE expenses DROP COLUMN recurring_id;
    CREATE INDEX expenses_paid ON expenses (paid_at);
    DROP TABLE recurring_expenses;
    DROP INDEX invoices_issued;
    ALTER TABLE invoices DROP COLUMN section;
    CREATE INDEX invoices_issued ON invoices (issued_at);"),
    // 30: each patient's file number on this computer, the patients already here numbered in the
    // order they were added (patients::number_new_files). Local only: never sent.
    Migration::Code(|db| {
        db.execute_batch(
            "ALTER TABLE patients ADD COLUMN file_number INTEGER;  -- from 1001; NULL only until numbered
             CREATE INDEX patients_file_number ON patients (file_number);",
        )?;
        crate::patients::number_new_files(db)
    }),
    // 31: the server's treatment types, which every treatment names now; a patient's optional father's
    // name, synced like their landline. Types are pulled, never pushed (sync.rs): every pull starts from
    // the beginning once, as only a pull from revision 0 sends the whole list.
    Migration::Sql("CREATE TABLE treatment_types (
        id     BLOB PRIMARY KEY,          -- TreatmentType.id, chosen by the server
        name   TEXT NOT NULL,
        active INTEGER NOT NULL           -- 1: offered for treatments recorded or changed now
    );
    -- Not a foreign key: a pull may bring a treatment a page before its type. NULL only on
    -- treatments recorded before types existed.
    ALTER TABLE treatments ADD COLUMN treatment_type_id BLOB;
    ALTER TABLE treatments ADD COLUMN rejected_reason TEXT NOT NULL DEFAULT '';  -- RejectedRecord.reason while sync_state is 'rejected'
    ALTER TABLE patients ADD COLUMN father_name TEXT NOT NULL DEFAULT '';  -- '' for none
    DELETE FROM sync_cursors;"),
    // 32: what the clinic paid its colleagues (colleague_payments.rs). Financial: local only.
    Migration::Sql("CREATE TABLE colleague_payments (
        id          BLOB PRIMARY KEY,     -- random, 16 bytes
        user_id     BLOB NOT NULL,        -- server user id (users.id) of who was paid
        kind        TEXT NOT NULL,        -- one of colleague_payments::KINDS
        amount      REAL NOT NULL,        -- stored amount (src/i18n/currency.ts), always positive
        method      TEXT NOT NULL,        -- one of payments::METHODS
        paid_at     INTEGER NOT NULL,     -- unix milliseconds
        reference   TEXT NOT NULL DEFAULT '',  -- tracking code; '' for none
        notes       TEXT NOT NULL DEFAULT '',
        recorded_by BLOB NOT NULL,        -- server user id (users.id) of who recorded it
        created_at  INTEGER NOT NULL,     -- unix milliseconds
        updated_at  INTEGER NOT NULL      -- unix milliseconds
    );
    CREATE INDEX colleague_payments_paid ON colleague_payments (paid_at);
    CREATE INDEX colleague_payments_user ON colleague_payments (user_id, paid_at);"),
    // 33: working hours are no longer turned on or off: permissions alone decide who uses them.
    Migration::Sql("DROP TABLE clinic_settings;"),
    // 34: staff see the colleagues online on the local network (lan.rs).
    Migration::Code(|db| crate::roles::grant_staff(db, crate::roles::MESSAGES_USE)),
    // 35: a discount taken off a treatment's fee (treatment_fees.rs) and off an invoice's items (invoices.rs).
    Migration::Sql("ALTER TABLE treatment_fees ADD COLUMN discount REAL NOT NULL DEFAULT 0;  -- stored amount, at most amount
    ALTER TABLE invoices ADD COLUMN discount REAL NOT NULL DEFAULT 0;  -- stored amount, at most the items' total"),
    // 36: whether each user takes part in messaging on the local network while logged in here (lan_setting.rs).
    Migration::Sql("ALTER TABLE users ADD COLUMN lan_enabled INTEGER NOT NULL DEFAULT 1;"),
    // 37: a discount given with a patient's payment, taken off what they owe (payments.rs).
    Migration::Sql("ALTER TABLE patient_payments ADD COLUMN discount REAL NOT NULL DEFAULT 0;  -- stored amount; 0 for a refund"),
    // 38: whether a patient's visit for an appointment was closed (appointment_status).
    Migration::Code(appointment_status),
    // 39: indexes for reports by date (reports.rs, treatments_report.rs, expense_summary.rs), a patient's
    // appointments (patients::list_patients), the current version of an alert (medical_alerts.rs), and the
    // records waiting to be sent (sync.rs). The `_waiting` conditions must stay the same text as sync::WAITING,
    // or SQLite will not use them. IF NOT EXISTS, for a test database that ran it as 38 (migrate).
    Migration::Sql("CREATE INDEX IF NOT EXISTS treatments_performed ON treatments (performed_at);
    CREATE INDEX IF NOT EXISTS patient_payments_paid ON patient_payments (paid_at);
    CREATE INDEX IF NOT EXISTS invoice_payments_paid ON invoice_payments (paid_at);
    CREATE INDEX IF NOT EXISTS appointments_patient ON appointments (patient_id, scheduled_at);
    CREATE INDEX IF NOT EXISTS medical_alerts_replaces ON medical_alerts (replaces_id);
    CREATE INDEX IF NOT EXISTS patients_waiting ON patients (updated_at) WHERE sync_state IN ('new', 'changed');
    CREATE INDEX IF NOT EXISTS treatments_waiting ON treatments (updated_at) WHERE sync_state IN ('new', 'changed');
    CREATE INDEX IF NOT EXISTS appointments_waiting ON appointments (updated_at) WHERE sync_state IN ('new', 'changed');
    CREATE INDEX IF NOT EXISTS suppliers_waiting ON suppliers (updated_at) WHERE sync_state IN ('new', 'changed');
    CREATE INDEX IF NOT EXISTS medical_alerts_waiting ON medical_alerts (recorded_at, id) WHERE sync_state IN ('new', 'changed');"),
    // 40: the AI assistant's history and action log (assistant_history.rs). Local only: never synced or sent.
    // IF NOT EXISTS, for a test database that ran it as 38 (migrate).
    Migration::Sql("CREATE TABLE IF NOT EXISTS ai_conversations (
        id         BLOB PRIMARY KEY,      -- random, 16 bytes; local only, never the conversation id sent to the server
        user_id    BLOB NOT NULL,         -- server user id (users.id) of the colleague whose conversation it is
        created_at INTEGER NOT NULL,      -- unix milliseconds
        updated_at INTEGER NOT NULL       -- unix milliseconds: when its latest message was written
    );
    CREATE INDEX IF NOT EXISTS ai_conversations_user ON ai_conversations (user_id, updated_at);
    CREATE TABLE IF NOT EXISTS ai_messages (
        id                 BLOB PRIMARY KEY,   -- random, 16 bytes
        conversation_id    BLOB NOT NULL,      -- ai_conversations.id
        seq                INTEGER NOT NULL,   -- position in the conversation, from 1
        kind               TEXT NOT NULL,      -- one of MESSAGE_KINDS: 'user', 'assistant' or 'card'
        text               TEXT NOT NULL DEFAULT '',   -- user: as typed; assistant: names filled in; card: ''
        images             INTEGER NOT NULL DEFAULT 0, -- user: how many images were attached; nothing else about them
        voice_notes        INTEGER NOT NULL DEFAULT 0, -- user: 1 if a voice note was attached; nothing else about it
        tool               TEXT NOT NULL DEFAULT '',   -- card: the tool, or 'undo'
        outcome            TEXT NOT NULL DEFAULT '',   -- card: one of CARD_OUTCOMES
        patient_id         BLOB,               -- card: the patient shown, chosen or booked (a reference; rebuilt on reopening)
        appointment_id     BLOB,               -- card: the appointment written (a reference)
        clash_warning      INTEGER NOT NULL DEFAULT 0, -- card: 1 if a clash warning was shown; never which kind
        check_not_run      INTEGER NOT NULL DEFAULT 0, -- card: 1 if the other computers could not be checked
        missing_permission TEXT NOT NULL DEFAULT '',   -- card: the permission key refused; '' if none
        created_at         INTEGER NOT NULL    -- unix milliseconds
    );
    CREATE UNIQUE INDEX IF NOT EXISTS ai_messages_conversation ON ai_messages (conversation_id, seq);
    CREATE TABLE IF NOT EXISTS ai_actions (
        id                 BLOB PRIMARY KEY,   -- random, 16 bytes
        turn_id            BLOB,               -- the turn id sent to the server; NULL for an undo
        call_id            TEXT,               -- the server's tool call id; NULL for an undo
        user_id            BLOB NOT NULL,      -- server user id (users.id) of who ran it
        tool               TEXT NOT NULL,      -- the tool, or 'undo'
        outcome            TEXT NOT NULL,      -- one of ACTION_OUTCOMES
        confirmed          INTEGER NOT NULL DEFAULT 0, -- 1: the colleague clicked a card; 0: automatic, or nothing written
        patient_id         BLOB,               -- the patient of the appointment; NULL if none was reached
        appointment_id     BLOB,               -- the appointment written; NULL if none
        scheduled_at       INTEGER,            -- unix ms: the appointment's time after the action (before it, for a cancel or undo)
        clash_warning      INTEGER NOT NULL DEFAULT 0, -- 1 if a clash warning was shown; never which kind (SEC-008 R2)
        check_not_run      INTEGER NOT NULL DEFAULT 0, -- 1 if the other computers could not be checked
        missing_permission TEXT NOT NULL DEFAULT '',   -- the permission key refused, for 'denied'; '' otherwise
        recorded_at        INTEGER NOT NULL    -- unix milliseconds
    );
    CREATE UNIQUE INDEX IF NOT EXISTS ai_actions_call ON ai_actions (turn_id, call_id);
    CREATE INDEX IF NOT EXISTS ai_actions_recorded ON ai_actions (recorded_at);"),
    // 41: where an assistant conversation started and where an action's turn came from, one of
    // assistant_history::ORIGINS. Local only. Checks the columns first, for a test database that ran it as 39 (migrate).
    Migration::Code(assistant_origin_columns),
    // 42: the payment an assistant action recorded or removed, and its amount (assistant_history.rs). Financial: local only.
    // Checks the columns first, as 41 does, so that running it again adds nothing.
    Migration::Code(assistant_payment_columns),
    // 43: the phones that logged in here with the password (phone_keys.rs). Local only.
    Migration::Sql("CREATE TABLE IF NOT EXISTS phone_keys (
        key_hash     BLOB PRIMARY KEY,   -- SHA-256 of the phone's random key, 32 bytes; the key itself is not kept
        user_id      BLOB NOT NULL,      -- the colleague it logged in as (users.id)
        device_name  TEXT NOT NULL,      -- as the phone calls itself, for display only
        created_at   INTEGER NOT NULL,   -- unix milliseconds
        last_used_at INTEGER NOT NULL    -- unix milliseconds
    );"),
    // 44: the name of a patient's optional supplementary insurance, synced like their father's name. Every pull starts
    // from the beginning once: an older version of the app dropped the names it received. Checks the column first, as 41 does.
    Migration::Code(patient_supplementary_insurance),
    // 45: what a phone says of itself (phone_keys.rs), to recognize it and to show it to its colleague. Checks the columns
    // first, as 41 does.
    Migration::Code(phone_about_columns),
    // 46: the clinic's other computers this one makes its data the same as over the local network (lan_share.rs),
    // and what that needs to know (lan_sync.rs). Local only. IF NOT EXISTS, so that running it again adds nothing.
    Migration::Sql("CREATE TABLE IF NOT EXISTS lan_shares (
        installation_id BLOB PRIMARY KEY,   -- the other computer
        computer_name   TEXT NOT NULL,
        accepted        INTEGER NOT NULL,   -- 1: may share; 0: declined
        decided_by      BLOB NOT NULL,      -- server user id (users.id) of who decided
        decided_at      INTEGER NOT NULL,   -- unix milliseconds
        mark            TEXT,               -- the same on both computers while their common versions are (lan_sync.rs)
        last_synced_at  INTEGER NOT NULL DEFAULT 0  -- unix seconds; 0: never
    );
    CREATE TABLE IF NOT EXISTS lan_base (                 -- the last version of each record both computers had
        installation_id BLOB NOT NULL,
        table_name      TEXT NOT NULL,
        row_key         TEXT NOT NULL,      -- the record's primary key, a JSON array
        hash            TEXT NOT NULL,
        data            TEXT NOT NULL,      -- the record, JSON
        PRIMARY KEY (installation_id, table_name, row_key)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS lan_conflicts (            -- fields changed differently on both computers
        installation_id BLOB NOT NULL,
        table_name      TEXT NOT NULL,
        row_key         TEXT NOT NULL,
        field           TEXT NOT NULL,      -- a column; '' for the whole record
        mine            TEXT NOT NULL,      -- JSON
        theirs          TEXT NOT NULL,      -- JSON
        keep_mine       INTEGER,            -- what a colleague chose; NULL until then
        PRIMARY KEY (installation_id, table_name, row_key, field)
    ) WITHOUT ROWID;"),
    // 47: messages and files between colleagues on the local network (lan_chat.rs). Local only.
    Migration::Code(lan_messages_table),
    // 48: the state of each of a patient's teeth, synced (teeth.rs). Every pull starts from the beginning once: an
    // older version of the app dropped the teeth it received.
    Migration::Sql("CREATE TABLE IF NOT EXISTS patient_teeth (
        id          BLOB PRIMARY KEY,     -- teeth::tooth_id: the same for this tooth of this patient everywhere
        patient_id  BLOB NOT NULL,        -- patients.id
        number      INTEGER NOT NULL,     -- FDI, e.g. 36
        status      TEXT NOT NULL,        -- one of teeth::STATUSES
        caries      INTEGER NOT NULL,     -- 0 or 1, as the next three
        filled      INTEGER NOT NULL,
        root_canal  INTEGER NOT NULL,
        crown       INTEGER NOT NULL,
        mesial_tilt INTEGER NOT NULL,     -- degrees, positive towards the midline
        buccal_tilt INTEGER NOT NULL,     -- degrees, positive towards the cheek or lip
        depth       INTEGER NOT NULL,     -- in the bone, tenths of a millimetre
        notes       TEXT NOT NULL,
        updated_at  INTEGER NOT NULL,     -- unix milliseconds
        created_at  INTEGER NOT NULL,     -- unix milliseconds
        sync_state  TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS patient_teeth_patient ON patient_teeth (patient_id);
    CREATE INDEX IF NOT EXISTS patient_teeth_waiting ON patient_teeth (updated_at) WHERE sync_state IN ('new', 'changed');
    DELETE FROM sync_cursors;"),
];

/// Migration 47: the table, and staff may send files as they may message.
fn lan_messages_table(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS lan_messages (
            owner_id        BLOB NOT NULL,      -- server user id (users.id) of the colleague whose copy it is
            id              BLOB NOT NULL,      -- random, 16 bytes; the same in the other colleague's copy
            colleague_id    BLOB NOT NULL,      -- server user id of the other colleague
            colleague_name  TEXT NOT NULL,      -- as it was then: they may not be in users here
            installation_id BLOB NOT NULL,      -- the computer they were logged in on; a received file is fetched from it
            outgoing        INTEGER NOT NULL,   -- 1: sent by the owner
            unread          INTEGER NOT NULL,   -- 1: received and not seen yet
            text            TEXT NOT NULL,      -- '' for a file
            file_name       TEXT,               -- NULL for a text
            file_size       INTEGER,            -- bytes
            file_path       TEXT,               -- where it was sent from, or saved here; NULL until saved
            at              INTEGER NOT NULL,   -- unix milliseconds, by this computer's clock
            PRIMARY KEY (owner_id, id)          -- both copies may meet in one database (merge_contents)
        );
        CREATE INDEX IF NOT EXISTS lan_messages_conversation ON lan_messages (owner_id, colleague_id, at);",
    )?;
    crate::roles::grant_staff(db, crate::roles::MESSAGES_FILES)
}

fn phone_about_columns(db: &Connection) -> rusqlite::Result<()> {
    add_missing_columns(
        db,
        "phone_keys",
        &[
            ("phone_id", "TEXT"),                       // the phone's own id, 64 hex digits; NULL if it gave none
            ("owner_name", "TEXT NOT NULL DEFAULT ''"), // what its owner calls it; '' if unknown
        ],
    )
}

fn patient_supplementary_insurance(db: &Connection) -> rusqlite::Result<()> {
    if column_names(db, "main", "patients")?.iter().any(|column| column == "supplementary_insurance") {
        return Ok(());
    }
    db.execute_batch(
        "ALTER TABLE patients ADD COLUMN supplementary_insurance TEXT NOT NULL DEFAULT '';  -- '' for none
         DELETE FROM sync_cursors;",
    )
}

fn assistant_payment_columns(db: &Connection) -> rusqlite::Result<()> {
    add_missing_columns(
        db,
        "ai_actions",
        &[
            ("payment_id", "BLOB"), // patient_payments.id; still set after an undo removed that row
            ("amount", "REAL"),     // stored amount, as in patient_payments.amount
        ],
    )
}

/// Adds each of `columns` (name and definition) that `table` does not have yet.
fn add_missing_columns(db: &Connection, table: &str, columns: &[(&str, &str)]) -> rusqlite::Result<()> {
    let existing = column_names(db, "main", table)?;
    for (name, definition) in columns {
        if !existing.iter().any(|column| column == name) {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {name} {definition};"))?;
        }
    }
    Ok(())
}

/// The `origin` migration (mobile db-design.md): existing rows read 'desktop', which is right, since
/// no phone existed before. SQLite's ADD COLUMN has no IF NOT EXISTS, hence the check.
fn assistant_origin_columns(db: &Connection) -> rusqlite::Result<()> {
    for table in ["ai_conversations", "ai_actions"] {
        if !column_names(db, "main", table)?.iter().any(|column| column == "origin") {
            db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN origin TEXT NOT NULL DEFAULT 'desktop';"))?;
        }
    }
    Ok(())
}

/// Migration 21: the roles table, with the built-in staff role that every user but
/// the manager had so far, allowed what staff could do then. The manager's role is
/// not stored: it has every permission.
fn roles_table(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE roles (
            id          TEXT PRIMARY KEY,     -- 'staff', or random 16 bytes in hex
            name        TEXT NOT NULL,        -- '' for the staff role until renamed
            description TEXT NOT NULL DEFAULT '',
            permissions TEXT NOT NULL,        -- JSON array of permission keys (roles::PERMISSIONS)
            created_at  INTEGER NOT NULL,     -- unix milliseconds
            updated_at  INTEGER NOT NULL      -- unix milliseconds
        );",
    )?;
    crate::roles::insert_staff_role(db)
}

/// The appointment status migration: whether a patient's visit for an appointment was closed (closeout.rs,
/// appointments.rs), synced as Appointment.status. Existing appointments stay 'scheduled': nobody marked them.
/// The column is added only if missing: a test database may run it again (migrate).
fn appointment_status(db: &Connection) -> rusqlite::Result<()> {
    if has_appointment_status(db)? {
        return Ok(());
    }
    db.execute_batch("ALTER TABLE appointments ADD COLUMN status TEXT NOT NULL DEFAULT 'scheduled';  -- one of appointments::STATUSES")
}

/// How many migrations come before the appointment status one.
const BEFORE_APPOINTMENT_STATUS: i64 = 37;

fn has_appointment_status(db: &Connection) -> rusqlite::Result<bool> {
    Ok(column_names(db, "main", "appointments")?.iter().any(|column| column == "status"))
}

/// Migration 6: the users' notes per day of working hours. An early build's
/// migration 4 gave each entry its own notes instead; that column goes, and the
/// table may already be here from another early build.
fn work_day_notes(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS work_day_notes (
            user_id    BLOB NOT NULL,         -- server user id (users.id)
            day        TEXT NOT NULL,         -- local day, Gregorian YYYY-MM-DD
            notes      TEXT NOT NULL,
            updated_at INTEGER NOT NULL,      -- unix milliseconds
            PRIMARY KEY (user_id, day)        -- the same anywhere: safe to merge (merge_contents)
        );",
    )?;
    if column_names(db, "main", "work_hours")?.iter().any(|c| c == "notes") {
        db.execute_batch("ALTER TABLE work_hours DROP COLUMN notes;")?;
    }
    Ok(())
}

/// Migration 3. Patient ids are now derived from the code alone (patients::patient_id),
/// so every patient gets its new id, and their treatments follow, the same as the
/// server's migration 00015_identity_code.sql. The server sends every patient and
/// treatment again under the new ids, which then meet the local ones. Codes are kept
/// as they were (a national ID stays its 10 digits).
fn identity_code(db: &Connection) -> rusqlite::Result<()> {
    let patients: Vec<(Vec<u8>, String)> = {
        let mut statement = db.prepare("SELECT id, identity FROM patients ORDER BY updated_at DESC")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut seen = std::collections::HashSet::new();
    for (old, code) in patients {
        let new = crate::patients::patient_id(&code);
        db.execute("UPDATE treatments SET patient_id = ?2 WHERE patient_id = ?1", params![old, new])?;
        if seen.insert(new) {
            db.execute("UPDATE patients SET id = ?2 WHERE id = ?1", params![old, new])?;
        } else {
            // The same code under both old types: one person now, the latest change kept.
            db.execute("DELETE FROM patients WHERE id = ?1", [old])?;
        }
    }
    db.execute_batch(
        // Refused patients were never stored by the server; the old rules (e.g. the
        // national ID check digit) may be why, so they are sent again.
        "UPDATE patients SET sync_state = 'new' WHERE sync_state = 'rejected';
         DROP INDEX patients_identity;
         ALTER TABLE patients DROP COLUMN identity_type;
         ALTER TABLE patients DROP COLUMN nationality;
         CREATE UNIQUE INDEX patients_identity ON patients (identity);",
    )
}

/// `sync_state` of a synced record that the server has never stored: new here, or
/// refused so far. A patient's identity may still change (see patients::save_patient).
pub const SYNC_NEW: &str = "new";
/// Changed here since the server last stored it: waits to be sent.
pub const SYNC_CHANGED: &str = "changed";
/// The same as on the server, as far as this computer knows.
pub const SYNC_SYNCED: &str = "synced";
/// The server refused it (PushResponse.rejected): not sent again until it is changed.
pub const SYNC_REJECTED: &str = "rejected";

/// Tables whose rows are sent to the server (sync.rs). Each has `updated_at` and `sync_state`.
pub const SYNCED_TABLES: &[&str] = &["patients", "treatments", "medical_alerts", "patient_teeth", "appointments", "suppliers"];

/// Tables that never leave this computer: who may log in here and their roles,
/// sync bookkeeping, users added offline, working hours, reminders, colleagues' messages, and **every financial table** (fees,
/// payments, balances, debts...). Financial data must never reach the server, so
/// a financial table always goes here, never in SYNCED_TABLES.
///
/// Every table must be in exactly one of the two lists; a test checks it, so a
/// new table cannot be added without deciding whether it is synced.
#[allow(dead_code)] // Read by the test that checks every table is classified.
pub const LOCAL_ONLY_TABLES: &[&str] = &[
    "users",
    "roles",
    "sync_cursors",
    "work_hours",
    "work_day_notes",
    "patient_payments",
    "reminders",
    "treatment_fees",
    "pending_members",
    "expense_categories",
    "expenses",
    "cities",
    "treatment_types",
    "invoices",
    "invoice_items",
    "invoice_payments",
    "invoice_log",
    "colleague_payments",
    "ai_conversations",
    "ai_messages",
    "ai_actions",
    "phone_keys",
    "lan_shares",
    "lan_base",
    "lan_conflicts",
    "lan_messages",
];

/// The schema version this app writes: how many migrations it has.
pub fn latest_schema_version() -> i64 {
    MIGRATIONS.len() as i64
}

/// How many migrations `schema` ("main" or an attached database) has had.
pub fn schema_version(conn: &Connection, schema: &str) -> rusqlite::Result<i64> {
    conn.pragma_query_value(Some(schema), "user_version", |row| row.get(0))
}

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let mut applied = schema_version(conn, "main")?;
    // A test database of a development build whose own changes were numbered 38 and 39 before they were
    // merged (D-072): without the real 38 it runs again from there. The steps 38 to 43 only add what is missing.
    // Only those two numbers: a later version never goes back.
    if (BEFORE_APPOINTMENT_STATUS + 1..=BEFORE_APPOINTMENT_STATUS + 2).contains(&applied) && !has_appointment_status(conn)? {
        applied = BEFORE_APPOINTMENT_STATUS;
    }
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(applied as usize) {
        let tx = conn.unchecked_transaction()?;
        match migration {
            Migration::Sql(sql) => tx.execute_batch(sql)?,
            Migration::Code(run) => run(&tx)?,
        }
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// Records a login and returns the user's local role. New users get `default_role`.
pub fn record_login(
    conn: &Connection,
    user_id: &[u8],
    username: &str,
    full_name: &str,
    default_role: &str,
    now: i64,
) -> rusqlite::Result<String> {
    conn.execute(
        "INSERT INTO users (id, username, full_name, role, created_at, last_login_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (id) DO UPDATE SET username = ?2, full_name = ?3, last_login_at = ?5",
        params![user_id, username, full_name, default_role, now],
    )?;
    conn.query_row("SELECT role FROM users WHERE id = ?1", [user_id], |row| row.get(0))
        .optional()
        .map(|role| role.unwrap_or_else(|| default_role.to_owned()))
}

/// A member of the clinic known on this installation, sent to the frontend.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUser {
    /// Server user id, 32 hex digits.
    pub id: String,
    pub username: String,
    pub full_name: String,
    /// Gregorian "YYYY-MM-DD", or empty if unknown.
    pub birth_date: String,
    /// Only doctors can be picked as having performed a treatment.
    pub is_doctor: bool,
    /// Their role here (roles.rs).
    pub role: String,
}

/// Gives the user `user_id` the role `role` (roles.rs checks who may).
pub fn set_role(conn: &Connection, user_id: &[u8], role: &str) -> rusqlite::Result<()> {
    conn.execute("UPDATE users SET role = ?2 WHERE id = ?1", params![user_id, role])?;
    Ok(())
}

/// Adds a user created from this computer (members.rs) before they ever log in
/// here, so they can be picked at once (e.g. for working hours). A user already
/// here keeps their role; only their names and doctor flag are refreshed.
pub fn add_user(
    conn: &Connection,
    user_id: &[u8],
    username: &str,
    full_name: &str,
    is_doctor: bool,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO users (id, username, full_name, role, is_doctor, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET username = ?2, full_name = ?3, is_doctor = ?5",
        params![user_id, username, full_name, ROLE_STAFF, is_doctor, now],
    )?;
    Ok(())
}

/// Everyone who has logged in here, was added from here or is a member of the
/// clinic (`set_member_details`), by name: whose names treatments show, and, among
/// the doctors, who can be picked as having performed one.
pub fn list_users(conn: &Connection) -> rusqlite::Result<Vec<LocalUser>> {
    let mut statement =
        conn.prepare("SELECT id, username, full_name, birth_date, is_doctor, role FROM users ORDER BY full_name, username")?;
    let rows = statement.query_map([], |row| {
        Ok(LocalUser {
            id: hex::encode(row.get::<_, Vec<u8>>(0)?),
            username: row.get(1)?,
            full_name: row.get(2)?,
            birth_date: row.get(3)?,
            is_doctor: row.get(4)?,
            role: row.get(5)?,
        })
    })?;
    rows.collect()
}

/// What the server says about a member's account, kept on the local users.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberDetails {
    /// Server user id (16 bytes).
    pub user_id: Vec<u8>,
    /// Empty until the person signs up.
    pub username: String,
    pub full_name: String,
    /// Gregorian "YYYY-MM-DD", or "".
    pub birth_date: String,
    pub is_doctor: bool,
}

/// Copies the current members' details from the server to the local users. Names
/// follow the server, e.g. those a person typed when signing up for an account
/// added here. A member not here yet is added as `add_user` does, so colleagues who
/// never logged in on this computer can be picked too; that gives them no offline
/// login (vault.rs holds those). A user already here keeps their role, and one who
/// is not in `members` stays as they are.
pub fn set_member_details(conn: &Connection, members: &[MemberDetails]) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(
        "INSERT INTO users (id, username, full_name, role, birth_date, is_doctor, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (id) DO UPDATE SET username = ?2, full_name = ?3, birth_date = ?5, is_doctor = ?6",
    )?;
    let now = crate::clock::now_unix();
    for member in members {
        statement.execute(params![
            member.user_id,
            member.username,
            member.full_name,
            ROLE_STAFF,
            member.birth_date,
            member.is_doctor,
            now
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_open_rekey() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(DATABASE_FILE);
        let (key1, key2) = ([1u8; 32], [2u8; 32]);

        let conn = create(&path, &key1).unwrap();
        assert_eq!(record_login(&conn, &[7; 16], "doctor", "Dr. A", ROLE_MANAGER, 100).unwrap(), ROLE_MANAGER);
        drop(conn);

        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.starts_with(b"SQLite format 3"), "database file is not encrypted");
        assert!(open(&path, &key2).is_err(), "opened with the wrong key");

        let conn = open(&path, &key1).unwrap();
        rekey(&conn, &key2).unwrap();
        drop(conn);
        assert!(open(&path, &key1).is_err(), "old key still works after rekey");

        let conn = open(&path, &key2).unwrap();
        // The role stays as stored, even if a different default is passed later.
        assert_eq!(record_login(&conn, &[7; 16], "doctor", "Dr. A", ROLE_STAFF, 200).unwrap(), ROLE_MANAGER);
        let users = list_users(&conn).unwrap();
        let doctor = LocalUser {
            id: hex::encode([7; 16]),
            username: "doctor".into(),
            full_name: "Dr. A".into(),
            birth_date: String::new(),
            is_doctor: false,
            role: ROLE_MANAGER.into(),
        };
        assert_eq!(users, [doctor.clone()]);

        // The server's details are copied to a user already here; the role stays.
        let details = MemberDetails {
            user_id: vec![7; 16],
            username: "doctor".into(),
            full_name: "Dr. A".into(),
            birth_date: "1985-07-31".into(),
            is_doctor: true,
        };
        set_member_details(&conn, &[details]).unwrap();
        assert_eq!(list_users(&conn).unwrap(), [LocalUser { birth_date: "1985-07-31".into(), is_doctor: true, ..doctor }]);
    }

    /// Colleagues who never logged in on this computer are known here too.
    #[test]
    fn members_are_added_from_the_server() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-members-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = create(&dir.join(DATABASE_FILE), &[3u8; 32]).unwrap();
        let member = |id: u8, name: &str, is_doctor: bool| MemberDetails {
            user_id: vec![id; 16],
            username: name.to_lowercase(),
            full_name: name.into(),
            birth_date: "1990-05-17".into(),
            is_doctor,
        };
        let known = |conn: &Connection| -> Vec<(String, bool, String)> {
            list_users(conn).unwrap().into_iter().map(|u| (u.full_name, u.is_doctor, u.role)).collect()
        };
        let user = |name: &str, is_doctor: bool, role: &str| (name.to_owned(), is_doctor, role.to_owned());

        // Only the first doctor logged in here; a former colleague is still here.
        record_login(&conn, &[1; 16], "a", "A", ROLE_MANAGER, 100).unwrap();
        record_login(&conn, &[9; 16], "gone", "Gone", ROLE_MANAGER, 100).unwrap();
        let members = [member(1, "A", true), member(2, "B", true), member(3, "C", true), member(4, "Nurse", false)];
        set_member_details(&conn, &members).unwrap();
        let expected = [
            user("A", true, ROLE_MANAGER), // keeps the role stored here
            user("B", true, ROLE_STAFF),
            user("C", true, ROLE_STAFF),
            user("Gone", false, ROLE_MANAGER), // not on the server's list: untouched
            user("Nurse", false, ROLE_STAFF),
        ];
        assert_eq!(known(&conn), expected);
        assert_eq!(list_users(&conn).unwrap()[1].birth_date, "1990-05-17");

        // Again, and with nothing read from the server (offline): nothing changes.
        set_member_details(&conn, &members).unwrap();
        set_member_details(&conn, &[]).unwrap();
        assert_eq!(known(&conn), expected);

        // A role given to an added member stays; the server's changes still come in.
        set_role(&conn, &[2; 16], ROLE_MANAGER).unwrap();
        set_member_details(&conn, &[member(2, "B2", false)]).unwrap();
        assert_eq!(known(&conn)[1], user("B2", false, ROLE_MANAGER));
    }

    /// A user added here has no username until the server shows they signed up.
    #[test]
    fn added_user_registered_after_sign_up() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-added-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = create(&dir.join(DATABASE_FILE), &[3u8; 32]).unwrap();

        add_user(&conn, &[5; 16], "", "Sara", false, 100).unwrap();
        assert_eq!(list_users(&conn).unwrap()[0].username, "");

        // Signed up with their own username and name.
        let member = MemberDetails {
            user_id: vec![5; 16],
            username: "sara".into(),
            full_name: "Sara Ahmadi".into(),
            birth_date: "1990-05-17".into(),
            is_doctor: false,
        };
        set_member_details(&conn, &[member]).unwrap();
        let user = &list_users(&conn).unwrap()[0];
        assert_eq!(
            (user.username.as_str(), user.full_name.as_str(), user.birth_date.as_str()),
            ("sara", "Sara Ahmadi", "1990-05-17")
        );
    }

    /// Reconnecting an offline session (auth::switch_online) rekeys the connection it keeps open.
    #[test]
    fn open_connection_keeps_working_after_rekey() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-rekey-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(DATABASE_FILE);
        let (key1, key2) = ([3u8; 32], [4u8; 32]);

        let conn = create(&path, &key1).unwrap();
        record_login(&conn, &[1; 16], "doctor", "Dr. A", ROLE_MANAGER, 100).unwrap();
        rekey(&conn, &key2).unwrap();
        // The same connection reads and writes on.
        record_login(&conn, &[2; 16], "nurse", "N. B", ROLE_STAFF, 200).unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM users", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);

        // Meanwhile only the new key opens the file.
        assert!(open(&path, &key1).is_err());
        drop(open(&path, &key2).unwrap());
        drop(conn);
        let conn = open(&path, &key2).unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM users", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    fn user_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn.prepare("SELECT username FROM users ORDER BY username").unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    }

    /// A backup copy (other key) replaces the contents of another open database in place.
    #[test]
    fn export_copy_and_replace_contents() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-copy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (key, copy_key, other_key) = ([6u8; 32], [7u8; 32], [8u8; 32]);

        let source = create(&dir.join("source.db"), &key).unwrap();
        record_login(&source, &[1; 16], "doctor", "Dr. A", ROLE_MANAGER, 100).unwrap();
        record_login(&source, &[2; 16], "nurse", "N. B", ROLE_STAFF, 100).unwrap();
        let copy_path = dir.join("copy.db");
        export_copy(&source, &copy_path, &copy_key).unwrap();
        assert!(open(&copy_path, &key).is_err(), "copy readable with the database key");
        let copy = open(&copy_path, &copy_key).unwrap();
        assert_eq!(schema_version(&copy, "main").unwrap(), latest_schema_version());
        assert_eq!(user_names(&copy), ["doctor", "nurse"]);
        drop(copy);

        // Another database, with other data and its own key, open as in a session.
        let target_path = dir.join("target.db");
        let target = create(&target_path, &other_key).unwrap();
        record_login(&target, &[3; 16], "someone", "S. C", ROLE_MANAGER, 100).unwrap();
        replace_contents(&target, &copy_path, &copy_key).unwrap();
        assert_eq!(user_names(&target), ["doctor", "nurse"]);
        assert_eq!(schema_version(&target, "main").unwrap(), latest_schema_version());
        drop(target);
        // Still encrypted with its own key only.
        assert_eq!(user_names(&open(&target_path, &other_key).unwrap()), ["doctor", "nurse"]);
        assert!(open(&target_path, &copy_key).is_err());

        // A failure (wrong key for the copy) leaves the open database untouched.
        let target = open(&target_path, &other_key).unwrap();
        assert!(replace_contents(&target, &copy_path, &key).is_err());
        assert_eq!(user_names(&target), ["doctor", "nurse"]);
    }

    /// Every table is either synced or local-only, and nothing that looks financial is synced.
    #[test]
    fn every_table_is_classified_for_sync() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-classify-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = create(&dir.join(DATABASE_FILE), &[9u8; 32]).unwrap();

        let mut tables = table_names(&conn, "main").unwrap();
        tables.sort();
        let mut classified: Vec<String> =
            SYNCED_TABLES.iter().chain(LOCAL_ONLY_TABLES).map(|t| t.to_string()).collect();
        classified.sort();
        assert_eq!(tables, classified, "add each new table to SYNCED_TABLES or LOCAL_ONLY_TABLES (financial: local only)");

        const FINANCIAL_WORDS: &[&str] =
            &["fee", "price", "cost", "amount", "payment", "paid", "balance", "debt", "invoice", "discount", "insurance", "money"];
        // Only the insurer's name, without any amount: the owner decided that it is shared like the patient's other details.
        const SHARED_COLUMNS: &[&str] = &["supplementary_insurance"];
        for table in SYNCED_TABLES {
            for column in column_names(&conn, "main", table).unwrap() {
                assert!(
                    SHARED_COLUMNS.contains(&column.as_str()) || !FINANCIAL_WORDS.iter().any(|word| column.contains(word)),
                    "{table}.{column} looks financial: financial data must stay in local-only tables"
                );
            }
            let columns = column_names(&conn, "main", table).unwrap();
            assert!(columns.contains(&"updated_at".to_string()) && columns.contains(&"sync_state".to_string()));
        }
    }

    /// Migration 3: patients get the ids the server gives them now, and their treatments follow.
    #[test]
    fn identity_code_migration_recomputes_patient_ids() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-identity-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[10u8; 32]).unwrap();
        for migration in &MIGRATIONS[..2] {
            let Migration::Sql(sql) = migration else { unreachable!() };
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 2).unwrap();

        // Under the old schema: a national ID, a FIDA code refused by the server, and
        // the same number once more under the other type (an older change).
        let patient = |id: u8, kind: &str, code: &str, nationality: &str, updated_at: i64, state: &str| {
            conn.execute(
                "INSERT INTO patients (id, identity_type, identity, nationality, first_name, last_name,
                    created_at, updated_at, sync_state)
                 VALUES (?1, ?2, ?3, ?4, 'A', 'B', 1, ?5, ?6)",
                params![[id; 16], kind, code, nationality, updated_at, state],
            )
            .unwrap();
        };
        patient(1, "national", "0012345679", "IR", 20, SYNC_SYNCED);
        patient(2, "foreign", "AB12345", "AF", 10, SYNC_REJECTED);
        patient(3, "foreign", "0012345679", "AF", 5, SYNC_NEW);
        for (treatment, patient) in [(7u8, 1u8), (8, 3)] {
            conn.execute(
                "INSERT INTO treatments (id, patient_id, performed_at, procedure, created_at, updated_at, sync_state)
                 VALUES (?1, ?2, 1, 'Filling', 1, 1, 'synced')",
                params![[treatment; 16], [patient; 16]],
            )
            .unwrap();
        }

        migrate(&conn).unwrap();
        assert_eq!(schema_version(&conn, "main").unwrap(), latest_schema_version());
        let national = crate::patients::patient_id("0012345679").to_vec();
        let foreign = crate::patients::patient_id("AB12345").to_vec();
        let mut statement = conn.prepare("SELECT id, sync_state FROM patients ORDER BY identity").unwrap();
        let rows: Vec<(Vec<u8>, String)> =
            statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(Result::unwrap).collect();
        assert_eq!(rows, [(national.clone(), SYNC_SYNCED.to_owned()), (foreign, SYNC_NEW.to_owned())]);
        let treatment_patients: Vec<Vec<u8>> = conn
            .prepare("SELECT patient_id FROM treatments")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(treatment_patients, [national.clone(), national]);
        let columns = column_names(&conn, "main", "patients").unwrap();
        assert!(!columns.iter().any(|c| c == "identity_type" || c == "nationality"));
    }

    /// DBA-021 finding 3: a clinic's database from before the origin migration keeps its rows, which
    /// read 'desktop'; the same when the step runs again under another number (D-072).
    #[test]
    fn assistant_origin_migration_keeps_existing_rows() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-origin-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[15u8; 32]).unwrap();
        // Everything before the origin step (41).
        let before = 40;
        for migration in &MIGRATIONS[..before] {
            match migration {
                Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                Migration::Code(run) => run(&conn).unwrap(),
            }
        }
        conn.pragma_update(None, "user_version", before as i64).unwrap();
        assert!(!column_names(&conn, "main", "ai_actions").unwrap().contains(&"origin".to_string()));
        conn.execute_batch(
            "INSERT INTO ai_conversations (id, user_id, created_at, updated_at) VALUES (x'01', x'0a', 11, 12);
             INSERT INTO ai_actions (id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id,
                scheduled_at, clash_warning, check_not_run, missing_permission, recorded_at)
             VALUES (x'02', x'03', 'c1', x'0a', 'create_appointment', 'succeeded', 1, x'04', x'05', 13, 1, 1, 'p', 14);",
        )
        .unwrap();
        let rows = |sql: &str| -> Vec<Vec<rusqlite::types::Value>> {
            let mut statement = conn.prepare(sql).unwrap();
            let columns = statement.column_count();
            let rows = statement.query_map([], |row| (0..columns).map(|i| row.get(i)).collect()).unwrap();
            rows.map(Result::unwrap).collect()
        };
        const CONVERSATIONS: &str = "SELECT id, user_id, created_at, updated_at FROM ai_conversations";
        const ACTIONS: &str = "SELECT id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id,
            scheduled_at, clash_warning, check_not_run, missing_permission, recorded_at FROM ai_actions";
        let old = (rows(CONVERSATIONS), rows(ACTIONS));

        for _ in 0..2 {
            migrate(&conn).unwrap();
            assert_eq!(schema_version(&conn, "main").unwrap() as usize, MIGRATIONS.len());
            assert_eq!((rows(CONVERSATIONS), rows(ACTIONS)), old, "nothing else changed");
            for table in ["ai_conversations", "ai_actions"] {
                let origins = rows(&format!("SELECT origin FROM {table}"));
                assert_eq!(origins, vec![vec![rusqlite::types::Value::Text("desktop".into())]], "{table}");
            }
            conn.pragma_update(None, "user_version", before as i64).unwrap();
        }
    }

    /// Payment db-design test 1: a clinic's log from before the payment columns keeps every row, with
    /// neither a payment nor an amount; the same when the step runs again.
    #[test]
    fn assistant_payment_migration_keeps_existing_rows() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-payment-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[16u8; 32]).unwrap();
        // Everything before the payment step (42).
        let before = 41;
        for migration in &MIGRATIONS[..before] {
            match migration {
                Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                Migration::Code(run) => run(&conn).unwrap(),
            }
        }
        conn.pragma_update(None, "user_version", before as i64).unwrap();
        conn.execute_batch(
            "INSERT INTO ai_actions (id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id,
                scheduled_at, clash_warning, check_not_run, missing_permission, recorded_at, origin)
             VALUES (x'02', x'03', 'c1', x'0a', 'create_appointment', 'succeeded', 1, x'04', x'05', 13, 1, 1, 'p', 14, 'phone');",
        )
        .unwrap();
        let row = |columns: &str| -> Vec<rusqlite::types::Value> {
            let mut statement = conn.prepare(&format!("SELECT {columns} FROM ai_actions")).unwrap();
            let count = statement.column_count();
            statement.query_row([], |row| (0..count).map(|i| row.get(i)).collect()).unwrap()
        };
        const OLD: &str = "id, turn_id, call_id, user_id, tool, outcome, confirmed, patient_id, appointment_id, scheduled_at,
            clash_warning, check_not_run, missing_permission, recorded_at, origin";
        let old = row(OLD);
        for _ in 0..2 {
            migrate(&conn).unwrap();
            assert_eq!(schema_version(&conn, "main").unwrap() as usize, MIGRATIONS.len());
            assert_eq!(row(OLD), old, "nothing else changed");
            assert_eq!(row("payment_id, amount"), [rusqlite::types::Value::Null, rusqlite::types::Value::Null]);
            conn.pragma_update(None, "user_version", before as i64).unwrap();
        }
        assert_eq!(column_names(&conn, "main", "ai_actions").unwrap().len(), 17, "each column once");
    }

    /// The origin migration (mobile db-design test 1) adds the columns once and is harmless when
    /// run again under another number (D-072).
    #[test]
    fn assistant_origin_migration_runs_twice() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-origin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conn = create(&dir.join(DATABASE_FILE), &[14u8; 32]).unwrap();
        for table in ["ai_conversations", "ai_actions"] {
            assert!(column_names(&conn, "main", table).unwrap().contains(&"origin".to_string()), "{table}");
        }
        assistant_origin_columns(&conn).unwrap();
        assistant_origin_columns(&conn).unwrap();
    }

    /// Migration 6 repairs a database that ran an early build's migration 4
    /// (notes per entry, no notes per day), and is harmless on a fresh one.
    #[test]
    fn work_day_notes_migration_repairs_early_builds() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-day-notes-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[12u8; 32]).unwrap();
        for migration in &MIGRATIONS[..3] {
            match migration {
                Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                Migration::Code(run) => run(&conn).unwrap(),
            }
        }
        // The early migration 4.
        conn.execute_batch(
            "CREATE TABLE work_hours (id BLOB PRIMARY KEY, user_id BLOB NOT NULL, started_at INTEGER NOT NULL,
                ended_at INTEGER, notes TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE INDEX work_hours_user ON work_hours (user_id, started_at);
             INSERT INTO work_hours (id, user_id, started_at, ended_at, created_at, updated_at)
                VALUES (x'01', x'02', 10, 20, 1, 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 4).unwrap();

        migrate(&conn).unwrap();
        assert_eq!(schema_version(&conn, "main").unwrap(), latest_schema_version());
        assert!(table_names(&conn, "main").unwrap().contains(&"work_day_notes".to_string()));
        assert!(!column_names(&conn, "main", "work_hours").unwrap().contains(&"notes".to_string()));
        let kept: i64 = conn.query_row("SELECT count(*) FROM work_hours", [], |row| row.get(0)).unwrap();
        assert_eq!(kept, 1, "entries are kept");

        // Running it again (e.g. a table already made by another early build) changes nothing.
        work_day_notes(&conn).unwrap();
    }

    /// Migration 29 turns every expense into a running cost, keeping its title and
    /// merging categories of the same name.
    #[test]
    fn expense_sections_migration_keeps_expenses() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-expense-sections-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[13u8; 32]).unwrap();
        conn.pragma_update(None, "user_version", 0).unwrap();
        for migration in &MIGRATIONS[..28] {
            match migration {
                Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                Migration::Code(run) => run(&conn).unwrap(),
            }
        }
        conn.execute_batch(
            "INSERT INTO expense_categories VALUES (x'01', 'purchase', 'Office', 1, 1), (x'02', 'service', 'Office', 1, 1);
             INSERT INTO recurring_expenses (id, name, amount, interval_unit, interval_count, created_at, updated_at)
                VALUES (x'09', 'Rent', 0, 'month', 1, 1, 1);
             INSERT INTO expenses (id, section, category_id, recurring_id, title, amount, method, paid_at, recorded_by, created_at, updated_at)
                VALUES (x'11', 'recurring', NULL, x'09', 'Rent', 5, 'cash', 1, x'aa', 1, 1),
                       (x'12', 'service', x'02', NULL, 'Repair', 3, 'cash', 1, x'aa', 1, 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 28).unwrap();

        migrate(&conn).unwrap();
        assert!(!table_names(&conn, "main").unwrap().contains(&"recurring_expenses".to_string()));
        let expenses: Vec<(String, Option<Vec<u8>>)> = conn
            .prepare("SELECT title, category_id FROM expenses ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(expenses, [("Rent".to_string(), None), ("Repair".to_string(), Some(vec![1u8]))]);
        let categories: i64 = conn.query_row("SELECT count(*) FROM expense_categories", [], |row| row.get(0)).unwrap();
        assert_eq!(categories, 1, "same-named categories merge");
    }

    #[test]
    fn check_file_without_key() {
        let dir = std::env::temp_dir().join(format!("dental-localdb-check-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(DATABASE_FILE);

        assert!(check_file(&path).is_err(), "missing");
        drop(create(&path, &[5u8; 32]).unwrap());
        assert_eq!(check_file(&path), Ok(()));

        let mut truncated = std::fs::read(&path).unwrap();
        truncated.truncate(100);
        std::fs::write(&path, &truncated).unwrap();
        assert!(check_file(&path).is_err(), "truncated");

        std::fs::write(&path, [PLAIN_SQLITE_HEADER.as_slice(), &[0u8; 4096 - 16]].concat()).unwrap();
        assert!(check_file(&path).is_err(), "not encrypted");

        std::fs::write(&path, []).unwrap();
        assert!(check_file(&path).is_err(), "empty");
    }

    /// A database with every migration before the appointment status one (38), as of an older app.
    fn database_before_appointment_status(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-localdb-{name}-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join(DATABASE_FILE)).unwrap();
        apply_key(&conn, &[13u8; 32]).unwrap();
        let before = BEFORE_APPOINTMENT_STATUS as usize;
        for migration in &MIGRATIONS[..before] {
            match migration {
                Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                Migration::Code(run) => run(&conn).unwrap(),
            }
        }
        conn.execute_batch(
            "INSERT INTO appointments (id, patient_id, scheduled_at, created_at, updated_at, sync_state)
                VALUES (x'01', x'02', 1, 1, 1, 'synced'), (x'03', x'02', 2, 1, 1, 'new');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", before as i64).unwrap();
        conn
    }

    fn statuses(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT status FROM appointments ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// The appointment status migration gives every existing appointment the status "scheduled": nobody marked
    /// them done.
    #[test]
    fn appointment_status_migration_keeps_appointments_scheduled() {
        let conn = database_before_appointment_status("appointment-status");
        migrate(&conn).unwrap();
        assert_eq!(statuses(&conn), ["scheduled", "scheduled"]);
    }

    /// A test database that already ran this change under another number (the column is there, with a "done")
    /// still opens: the migration adds nothing and keeps the statuses.
    #[test]
    fn appointment_status_migration_tolerates_an_existing_column() {
        let conn = database_before_appointment_status("appointment-status-again");
        conn.execute_batch("ALTER TABLE appointments ADD COLUMN status TEXT NOT NULL DEFAULT 'scheduled';
            UPDATE appointments SET status = 'done' WHERE id = x'01';")
            .unwrap();
        migrate(&conn).unwrap();
        assert_eq!(statuses(&conn), ["done", "scheduled"]);
        assert_eq!(schema_version(&conn, "main").unwrap(), latest_schema_version());
    }

    /// Everything the database holds: each table, index and trigger with its definition.
    fn schema(conn: &Connection) -> Vec<(String, String)> {
        conn.prepare("SELECT name, coalesce(sql, '') FROM sqlite_master ORDER BY name")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// Databases of the development builds that numbered their own changes 38 and 39 before the merge
    /// (D-072) get what they miss, keep their rows and end like every other database.
    #[test]
    fn databases_of_unmerged_builds_are_completed() {
        let expected = database_before_appointment_status("unmerged-none");
        migrate(&expected).unwrap();
        // What each branch ran after 37, as positions in today's list: 38 is the indexes, 39 the assistant, 40 its origin.
        for (branch, ran) in [("indexes", &[38usize][..]), ("assistant", &[39]), ("phone", &[39, 40])] {
            let conn = database_before_appointment_status(&format!("unmerged-{branch}"));
            for &index in ran {
                match &MIGRATIONS[index] {
                    Migration::Sql(sql) => conn.execute_batch(sql).unwrap(),
                    Migration::Code(run) => run(&conn).unwrap(),
                }
            }
            if ran.contains(&39) {
                conn.execute_batch("INSERT INTO ai_conversations (id, user_id, created_at, updated_at) VALUES (x'01', x'0a', 11, 12);").unwrap();
            }
            conn.pragma_update(None, "user_version", BEFORE_APPOINTMENT_STATUS + ran.len() as i64).unwrap();

            migrate(&conn).unwrap();
            assert_eq!(schema_version(&conn, "main").unwrap(), latest_schema_version(), "{branch}");
            assert_eq!(schema(&conn), schema(&expected), "{branch}");
            assert_eq!(statuses(&conn), ["scheduled", "scheduled"], "{branch}");
            let conversations: i64 = conn.query_row("SELECT count(*) FROM ai_conversations", [], |row| row.get(0)).unwrap();
            assert_eq!(conversations, i64::from(ran.contains(&39)), "{branch}");
        }
    }

    /// Only the two numbers those builds used run again: a version above this app's is left as it is.
    #[test]
    fn a_newer_database_without_the_status_is_left_alone() {
        let conn = database_before_appointment_status("newer");
        let before = schema(&conn);
        for version in [latest_schema_version(), latest_schema_version() + 4] {
            conn.pragma_update(None, "user_version", version).unwrap();
            migrate(&conn).unwrap();
            assert_eq!(schema_version(&conn, "main").unwrap(), version);
            assert_eq!(schema(&conn), before, "{version}");
        }
    }
}
