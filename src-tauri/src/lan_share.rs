//! Which of the clinic's computers share their database over the local network (lan_sync.rs),
//! and what they changed differently.
//!
//! Nothing is shared until someone with `database.share` has accepted on both computers: each
//! keeps its own answer (`lan_shares`) and tells the others (`Hello`). Taking it back on either
//! one stops it. Both must run the same version of the database.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::SessionInfo;
use crate::lan::Computer;
use crate::lan_sync::{self, Conflict};
use crate::message::Message;
use crate::roles::{self, DATABASE_CONFLICTS, DATABASE_SHARE};
use crate::{clock, device, localdb};

/// Tells the frontend that `computers` or `conflicts` may have changed.
pub const EVENT: &str = "lan-share";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn id_bytes(id: &str) -> Result<Vec<u8>, Message> {
    hex::decode(id).ok().filter(|bytes| bytes.len() == 16).ok_or_else(|| internal("invalid installation id"))
}

/// What a computer tells the others about sharing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// The version of its database (localdb::latest_schema_version).
    pub schema: i64,
    pub computer_name: String,
    /// The installations it accepted, hex.
    pub accepted: Vec<String>,
}

pub fn hello(db: &Connection) -> rusqlite::Result<Hello> {
    let mut statement = db.prepare_cached("SELECT installation_id FROM lan_shares WHERE accepted = 1 ORDER BY installation_id")?;
    let accepted = statement.query_map([], |row| Ok(hex::encode(row.get::<_, Vec<u8>>(0)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(Hello { schema: localdb::latest_schema_version(), computer_name: device::computer_name(), accepted })
}

/// Whether this computer accepted `installation`.
pub fn is_accepted(db: &Connection, installation: &[u8]) -> rusqlite::Result<bool> {
    let accepted = db.query_row("SELECT accepted FROM lan_shares WHERE installation_id = ?1", [installation], |row| row.get(0));
    Ok(accepted.optional()?.unwrap_or(false))
}

/// The computers this one (`me`) leads a round with now: both accepted, both on the same version.
pub fn led_from_here(db: &Connection, me: &[u8], online: Vec<Computer>) -> rusqlite::Result<Vec<Computer>> {
    let mut led = Vec::new();
    for computer in online {
        let ready = me < computer.installation_id.as_slice()
            && computer.hello.schema == localdb::latest_schema_version()
            && computer.hello.accepted.contains(&hex::encode(me));
        if ready && is_accepted(db, &computer.installation_id)? {
            led.push(computer);
        }
    }
    Ok(led)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    /// Nobody has answered here yet.
    Undecided,
    Declined,
    /// Accepted here, not there yet.
    Waiting,
    /// Accepted here; not on the network now.
    Offline,
    /// One of the two must be updated first.
    OtherVersion,
    Sharing,
}

/// Another computer of the clinic, for the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedComputer {
    pub installation_id: String,
    pub computer_name: String,
    /// Who is logged in there; empty while it is not on the network.
    pub full_name: String,
    pub state: State,
    /// Unix seconds; 0: never.
    pub last_synced_at: i64,
}

/// The computers on the network now, and those decided about before.
pub fn computers(db: &Connection, session: &SessionInfo, me: &[u8], online: &[Computer]) -> Result<Vec<SharedComputer>, Message> {
    roles::require(session, DATABASE_SHARE)?;
    let mut statement = db
        .prepare_cached("SELECT installation_id, computer_name, accepted, last_synced_at FROM lan_shares ORDER BY computer_name")
        .map_err(internal)?;
    let decided = statement
        .query_map([], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?, row.get::<_, i64>(3)?)))
        .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
        .map_err(internal)?;
    let state = |accepted: Option<bool>, computer: Option<&Computer>| match (accepted, computer) {
        (None, _) => State::Undecided,
        (Some(false), _) => State::Declined,
        (Some(true), None) => State::Offline,
        (Some(true), Some(there)) if there.hello.schema != localdb::latest_schema_version() => State::OtherVersion,
        (Some(true), Some(there)) if !there.hello.accepted.contains(&hex::encode(me)) => State::Waiting,
        (Some(true), Some(_)) => State::Sharing,
    };
    let mut list: Vec<SharedComputer> = online
        .iter()
        .map(|computer| {
            let known = decided.iter().find(|(id, ..)| *id == computer.installation_id);
            SharedComputer {
                installation_id: hex::encode(&computer.installation_id),
                computer_name: computer.hello.computer_name.clone(),
                full_name: computer.full_name.clone(),
                state: state(known.map(|known| known.2), Some(computer)),
                last_synced_at: known.map_or(0, |known| known.3),
            }
        })
        .collect();
    for (id, computer_name, accepted, last_synced_at) in decided {
        // This computer itself is in a backup of another one that was restored here.
        if id != me && !online.iter().any(|computer| computer.installation_id == id) {
            let (installation_id, full_name) = (hex::encode(id), String::new());
            list.push(SharedComputer { installation_id, computer_name, full_name, state: state(Some(accepted), None), last_synced_at });
        }
    }
    Ok(list)
}

/// Accepts or declines sharing with `installation`. Declining forgets what was common, so
/// accepting again later deletes nothing on either side.
pub fn decide(db: &Connection, session: &SessionInfo, installation: &str, online: &[Computer], accept: bool) -> Result<(), Message> {
    roles::require(session, DATABASE_SHARE)?;
    let id = id_bytes(installation)?;
    let user = hex::decode(&session.user_id).map_err(internal)?;
    let there = online.iter().find(|computer| computer.installation_id == id);
    let tx = db.unchecked_transaction().map_err(internal)?;
    let known = tx
        .execute(
            "UPDATE lan_shares SET accepted = ?2, decided_by = ?3, decided_at = ?4, mark = NULL WHERE installation_id = ?1",
            params![id, accept, user, clock::now_millis()],
        )
        .map_err(internal)?;
    if known == 0 {
        let there = there.ok_or_else(|| Message::new("lanShare.errors.notConnected"))?;
        tx.execute(
            "INSERT INTO lan_shares (installation_id, computer_name, accepted, decided_by, decided_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, there.hello.computer_name, accept, user, clock::now_millis()],
        )
        .map_err(internal)?;
    }
    for table in ["lan_base", "lan_conflicts"] {
        tx.execute(&format!("DELETE FROM {table} WHERE installation_id = ?1"), [&id]).map_err(internal)?;
    }
    tx.commit().map_err(internal)
}

// ---------------------------------------------------------------------------
// Conflicts

/// A value for display; the frontend formats it and names the codes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Shown {
    Empty,
    Text(String),
    Number(f64),
    /// A stored amount (src/i18n/currency.ts).
    Money(f64),
    /// Unix milliseconds.
    Time(i64),
    /// Gregorian YYYY-MM-DD.
    Day(String),
    /// A role's id and name (empty for a built-in one not renamed).
    Role { id: String, name: String },
    Permissions(Vec<String>),
    Items(Vec<Item>),
    Deleted,
    Kept,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub name: String,
    pub quantity: f64,
    pub unit: String,
    pub unit_price: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShownConflict {
    pub installation_id: String,
    pub computer_name: String,
    pub table: String,
    pub key: String,
    /// A column; empty for the whole record.
    pub field: String,
    /// What the record is about: a patient, a colleague, a title...
    pub about: String,
    pub mine: Shown,
    pub theirs: Shown,
}

/// How many conflicts wait for a choice, for everyone: who may not choose sees that some wait.
pub fn waiting(db: &Connection) -> Result<i64, Message> {
    db.query_row("SELECT count(*) FROM lan_conflicts WHERE keep_mine IS NULL", [], |row| row.get(0)).map_err(internal)
}

/// The conflicts nobody has chosen for yet.
pub fn conflicts(db: &Connection, session: &SessionInfo) -> Result<Vec<ShownConflict>, Message> {
    roles::require(session, DATABASE_CONFLICTS)?;
    let mut statement = db.prepare_cached("SELECT installation_id, computer_name FROM lan_shares").map_err(internal)?;
    let shares = statement
        .query_map([], |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)))
        .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
        .map_err(internal)?;
    let mut shown = Vec::new();
    for (id, computer_name) in shares {
        for conflict in lan_sync::conflicts(db, &id).map_err(internal)?.into_iter().filter(|conflict| conflict.keep_mine.is_none()) {
            shown.push(ShownConflict {
                installation_id: hex::encode(&id),
                computer_name: computer_name.clone(),
                about: about(db, &conflict).map_err(internal)?,
                mine: show(db, &conflict, &conflict.mine).map_err(internal)?,
                theirs: show(db, &conflict, &conflict.theirs).map_err(internal)?,
                table: conflict.table,
                key: conflict.key,
                field: conflict.field,
            });
        }
    }
    Ok(shown)
}

/// Chooses this computer's value or the other's; the next round applies it on both.
pub fn choose(
    db: &Connection,
    session: &SessionInfo,
    installation: &str,
    table: &str,
    key: &str,
    field: &str,
    keep_mine: bool,
) -> Result<(), Message> {
    roles::require(session, DATABASE_CONFLICTS)?;
    let chosen = db
        .execute(
            "UPDATE lan_conflicts SET keep_mine = ?5
             WHERE installation_id = ?1 AND table_name = ?2 AND row_key = ?3 AND field = ?4",
            params![id_bytes(installation)?, table, key, field, keep_mine],
        )
        .map_err(internal)?;
    if chosen == 0 {
        return Err(Message::new("lanShare.errors.conflictGone"));
    }
    Ok(())
}

/// The bytes of a blob as lan_sync writes it.
fn blob(value: &Value) -> Option<Vec<u8>> {
    hex::decode(value.get("b")?.as_str()?).ok()
}

fn number(value: &Value) -> Option<f64> {
    value.as_i64().map(|number| number as f64).or_else(|| value.get("r")?.as_str()?.parse().ok())
}

/// The name a query finds for `id`, or "".
fn name_of(db: &Connection, sql: &str, id: &[u8]) -> rusqlite::Result<String> {
    Ok(db.query_row(sql, [id], |row| row.get(0)).optional()?.unwrap_or_default())
}

const PATIENT_NAME: &str = "SELECT first_name || ' ' || last_name FROM patients WHERE id = ?1";
const USER_NAME: &str = "SELECT full_name FROM users WHERE id = ?1";
const SUPPLIER_NAME: &str = "SELECT name FROM suppliers WHERE id = ?1";

fn show(db: &Connection, conflict: &Conflict, value: &Value) -> rusqlite::Result<Shown> {
    let field = conflict.field.as_str();
    if field == lan_sync::WHOLE_RECORD {
        return Ok(if value.is_null() { Shown::Deleted } else { Shown::Kept });
    }
    if value.is_null() || value == "" {
        return Ok(Shown::Empty);
    }
    if let Some(id) = blob(value) {
        let sql = match field {
            "patient_id" => PATIENT_NAME,
            "supplier_id" => SUPPLIER_NAME,
            "category_id" => "SELECT name FROM expense_categories WHERE id = ?1",
            "treatment_type_id" => "SELECT name FROM treatment_types WHERE id = ?1",
            _ => USER_NAME,
        };
        return Ok(Shown::Text(name_of(db, sql, &id)?));
    }
    if let Some(text) = value.as_str() {
        return Ok(match (conflict.table.as_str(), field) {
            ("users", "role") => Shown::Role {
                id: text.to_owned(),
                name: db.query_row("SELECT name FROM roles WHERE id = ?1", [text], |row| row.get(0)).optional()?.unwrap_or_default(),
            },
            ("roles", "permissions") => Shown::Permissions(serde_json::from_str(text).unwrap_or_default()),
            (_, "birth_date" | "day") => Shown::Day(text.to_owned()),
            _ => Shown::Text(text.to_owned()),
        });
    }
    if let Some(items) = value.as_array() {
        let text = |item: &Value, column: &str| item[column].as_str().unwrap_or_default().to_owned();
        let items = items.iter().map(|item| Item {
            name: text(item, "name"),
            quantity: number(&item["quantity"]).unwrap_or(0.0),
            unit: text(item, "unit"),
            unit_price: number(&item["unit_price"]).unwrap_or(0.0),
        });
        return Ok(Shown::Items(items.collect()));
    }
    let number = number(value).unwrap_or(0.0);
    if field == "city_id" {
        let city = db.query_row("SELECT name FROM cities WHERE id = ?1", [number as i64], |row| row.get(0)).optional()?;
        return Ok(city.map_or(Shown::Empty, Shown::Text));
    }
    Ok(match field {
        "amount" | "discount" => Shown::Money(number),
        _ if field.ends_with("_at") => Shown::Time(number as i64),
        _ => Shown::Number(number),
    })
}

/// What the record is about, from this computer's copy of it; "" if it is gone here.
fn about(db: &Connection, conflict: &Conflict) -> rusqlite::Result<String> {
    let key: Value = serde_json::from_str(&conflict.key).unwrap_or(Value::Null);
    let by_id = |sql: &str| blob(&key[0]).map_or(Ok(String::new()), |id| name_of(db, sql, &id));
    match conflict.table.as_str() {
        "patients" => by_id(PATIENT_NAME),
        "users" | "work_day_notes" => by_id(USER_NAME),
        "suppliers" => by_id(SUPPLIER_NAME),
        "treatment_fees" => by_id(
            "SELECT p.first_name || ' ' || p.last_name FROM treatments t JOIN patients p ON p.id = t.patient_id WHERE t.id = ?1",
        ),
        table @ ("treatments" | "medical_alerts" | "appointments" | "patient_payments") => by_id(&format!(
            "SELECT p.first_name || ' ' || p.last_name FROM {table} r JOIN patients p ON p.id = r.patient_id WHERE r.id = ?1"
        )),
        "patient_teeth" => by_id(
            "SELECT p.first_name || ' ' || p.last_name || ' - ' || r.number FROM patient_teeth r
             JOIN patients p ON p.id = r.patient_id WHERE r.id = ?1",
        ),
        table @ ("colleague_payments" | "work_hours" | "reminders") => {
            by_id(&format!("SELECT u.full_name FROM {table} r JOIN users u ON u.id = r.user_id WHERE r.id = ?1"))
        }
        "expenses" => by_id("SELECT title FROM expenses WHERE id = ?1"),
        "expense_categories" => by_id("SELECT name FROM expense_categories WHERE id = ?1"),
        "invoices" => {
            by_id("SELECT i.number || ' - ' || s.name FROM invoices i JOIN suppliers s ON s.id = i.supplier_id WHERE i.id = ?1")
        }
        "invoice_payments" => by_id(
            "SELECT i.number || ' - ' || s.name FROM invoice_payments p JOIN invoices i ON i.id = p.invoice_id
             JOIN suppliers s ON s.id = i.supplier_id WHERE p.id = ?1",
        ),
        "roles" => Ok(db
            .query_row("SELECT name FROM roles WHERE id = ?1", [key[0].as_str()], |row| row.get(0))
            .optional()?
            .unwrap_or_default()),
        _ => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{ROLE_MANAGER, ROLE_STAFF};

    const ME: [u8; 16] = [1; 16];
    const OTHER: [u8; 16] = [2; 16];

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-lan-share-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[14u8; 32]).unwrap()
    }

    fn session(role: &str) -> SessionInfo {
        crate::lan_sync::tests::session(role)
    }

    fn other(accepted: &[[u8; 16]], schema: i64) -> Computer {
        let accepted = accepted.iter().map(hex::encode).collect();
        Computer {
            installation_id: OTHER.to_vec(),
            full_name: "Sara".into(),
            hello: Hello { schema, computer_name: "RECEPTION".into(), accepted },
        }
    }

    #[test]
    fn nothing_is_shared_until_both_accepted() {
        let db = database("accept");
        let manager = session(ROLE_MANAGER);
        let version = localdb::latest_schema_version();
        let state = |online: &[Computer]| computers(&db, &manager, &ME, online).unwrap()[0].state;
        let led = |online: Computer| led_from_here(&db, &ME, vec![online]).unwrap().len();
        let id = hex::encode(OTHER);

        assert_eq!(state(&[other(&[ME], version)]), State::Undecided);
        assert_eq!(led(other(&[ME], version)), 0, "accepted there only");
        decide(&db, &manager, &id, &[other(&[], version)], true).unwrap();
        assert_eq!(hello(&db).unwrap().accepted, [id.clone()]);
        assert_eq!((state(&[other(&[], version)]), led(other(&[], version))), (State::Waiting, 0));
        assert_eq!((state(&[other(&[ME], version)]), led(other(&[ME], version))), (State::Sharing, 1));
        assert_eq!((state(&[other(&[ME], version - 1)]), led(other(&[ME], version - 1))), (State::OtherVersion, 0));
        assert_eq!(state(&[]), State::Offline);
        assert_eq!(led_from_here(&db, &[3; 16], vec![other(&[[3; 16]], version)]).unwrap().len(), 0, "the smaller id leads");

        decide(&db, &manager, &id, &[], false).unwrap();
        assert_eq!((state(&[other(&[ME], version)]), led(other(&[ME], version))), (State::Declined, 0));
        assert!(hello(&db).unwrap().accepted.is_empty());
    }

    #[test]
    fn conflicts_are_shown_in_words_until_chosen() {
        let db = database("shown");
        let manager = session(ROLE_MANAGER);
        let id = hex::encode(OTHER);
        decide(&db, &manager, &id, &[other(&[], 1)], true).unwrap();
        db.execute_batch(
            "INSERT INTO patients (id, identity, first_name, last_name, created_at, updated_at) VALUES (x'05', '1', 'Ali', 'Ahmadi', 1, 1);
             INSERT INTO patient_payments (id, patient_id, kind, amount, method, paid_at, recorded_by, created_at, updated_at)
             VALUES (x'06', x'05', 'payment', 20.0, 'cash', 5, x'0a', 1, 1);
             INSERT INTO lan_conflicts (installation_id, table_name, row_key, field, mine, theirs) VALUES
                (x'02020202020202020202020202020202', 'patient_payments', '[{\"b\":\"06\"}]', 'amount', '{\"r\":\"20\"}', '{\"r\":\"30.5\"}'),
                (x'02020202020202020202020202020202', 'patients', '[{\"b\":\"05\"}]', '', '\"hash\"', 'null');",
        )
        .unwrap();
        let shown = conflicts(&db, &manager).unwrap();
        assert_eq!((shown[0].about.as_str(), &shown[0].mine, &shown[0].theirs), ("Ali Ahmadi", &Shown::Money(20.0), &Shown::Money(30.5)));
        assert_eq!((shown[1].about.as_str(), &shown[1].mine, &shown[1].theirs), ("Ali Ahmadi", &Shown::Kept, &Shown::Deleted));
        assert_eq!(waiting(&db).unwrap(), 2);
        choose(&db, &manager, &id, "patients", &shown[1].key, "", true).unwrap();
        assert_eq!((waiting(&db).unwrap(), conflicts(&db, &manager).unwrap().len()), (1, 1));
        assert_eq!(choose(&db, &manager, &id, "patients", "[]", "", true).unwrap_err().key, "lanShare.errors.conflictGone");
    }

    #[test]
    fn deciding_and_choosing_need_their_permissions() {
        let db = database("permissions");
        let staff = session(ROLE_STAFF);
        let id = hex::encode(OTHER);
        let denied = |result: Result<(), Message>| assert_eq!(result.unwrap_err().key, "roles.errors.denied");
        denied(decide(&db, &staff, &id, &[other(&[], 1)], true));
        denied(computers(&db, &staff, &ME, &[]).map(|_| ()));
        denied(conflicts(&db, &staff).map(|_| ()));
        denied(choose(&db, &staff, &id, "patients", "[]", "phone", true));
        assert_eq!(waiting(&db).unwrap(), 0);
    }
}
