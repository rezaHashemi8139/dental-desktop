//! What the clinic paid its colleagues: salaries, advances, bonuses, doctors'
//! shares and anything else, each to one user of this computer, with how much,
//! when, how, and optionally a tracking code and notes.
//!
//! Financial data: kept in the local database only (localdb::LOCAL_ONLY_TABLES),
//! never sent to the server. Seeing what everyone was paid and recording payments
//! need their own permissions (roles.rs), apart from the clinic's other expenses;
//! another lets each colleague see only what they were paid.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::expenses::optional_text;
use crate::message::Message;
use crate::payments::{check_reference, is_valid_amount, METHODS};
use crate::roles::{self, COLLEAGUE_PAYMENTS_OWN, COLLEAGUE_PAYMENTS_VIEW_ALL};
use crate::secure;

const MAX_NOTES_CHARS: usize = 1000;

/// What a payment was for (COLLEAGUE_PAYMENT_KINDS in src/lib/colleague-payments.ts,
/// `colleaguePayments.kinds.*` in the locale files).
pub const KINDS: &[&str] = &["salary", "advance", "bonus", "share", "other"];

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

/// A payment as typed in its form (src/lib/colleague-payments.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColleaguePaymentInput {
    /// Who was paid: a local user id (hex).
    pub user_id: String,
    /// One of KINDS.
    pub kind: String,
    /// Stored amount (src/i18n/currency.ts), always positive.
    pub amount: f64,
    /// One of payments::METHODS.
    pub method: String,
    /// Unix milliseconds.
    pub paid_at: i64,
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub notes: String,
}

/// A payment as stored, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColleaguePayment {
    pub id: String,
    pub user_id: String,
    pub kind: String,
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

const COLUMNS: &str = "id, user_id, kind, amount, method, paid_at, reference, notes, recorded_by, created_at, updated_at";

fn from_row(row: &Row) -> rusqlite::Result<ColleaguePayment> {
    Ok(ColleaguePayment {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        user_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        kind: row.get(2)?,
        amount: row.get(3)?,
        method: row.get(4)?,
        paid_at: row.get(5)?,
        reference: row.get(6)?,
        notes: row.get(7)?,
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(8)?),
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn get(db: &Connection, id: &[u8]) -> Result<Option<ColleaguePayment>, Message> {
    db.query_row(&format!("SELECT {COLUMNS} FROM colleague_payments WHERE id = ?1"), [id], from_row)
        .optional()
        .map_err(internal)
}

/// The colleague `input` pays, checked to be a user of this computer.
fn colleague(db: &Connection, input: &ColleaguePaymentInput) -> Result<[u8; 16], Message> {
    let id = parse_id(&input.user_id, "colleaguePayments.errors.colleagueNotFound")?;
    let known: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM users WHERE id = ?1)", [id], |row| row.get(0))
        .map_err(internal)?;
    if !known {
        return Err(err("colleaguePayments.errors.colleagueNotFound"));
    }
    Ok(id)
}

/// Records a payment (no `id`), or changes one.
pub fn save(
    db: &Connection,
    session: &SessionInfo,
    id: Option<&str>,
    input: &ColleaguePaymentInput,
    now: i64,
) -> Result<ColleaguePayment, Message> {
    let user = colleague(db, input)?;
    let kind = input.kind.trim();
    if !KINDS.contains(&kind) {
        return Err(err("colleaguePayments.errors.invalidKind"));
    }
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
    let target = match id {
        None => {
            let target = *secure::random_bytes::<16>();
            let recorded_by = parse_id(&session.user_id, "errors.unknown")?;
            tx.execute(
                "INSERT INTO colleague_payments (id, user_id, kind, amount, method, paid_at, reference, notes, recorded_by,
                    created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                params![target, user, kind, input.amount, method, input.paid_at, reference, notes, recorded_by, now],
            )
            .map_err(internal)?;
            target
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "colleaguePayments.errors.notFound")?;
            let changed = tx
                .execute(
                    "UPDATE colleague_payments SET user_id = ?2, kind = ?3, amount = ?4, method = ?5, paid_at = ?6,
                        reference = ?7, notes = ?8, updated_at = ?9
                     WHERE id = ?1",
                    params![target, user, kind, input.amount, method, input.paid_at, reference, notes, now],
                )
                .map_err(internal)?;
            if changed == 0 {
                return Err(err("colleaguePayments.errors.notFound"));
            }
            target
        }
    };
    let saved = get(&tx, &target)?.ok_or_else(|| internal("saved colleague payment not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// Deletes a payment for good (nothing to sync).
pub fn delete(db: &Connection, id: &str) -> Result<(), Message> {
    let target = parse_id(id, "colleaguePayments.errors.notFound")?;
    if db.execute("DELETE FROM colleague_payments WHERE id = ?1", [target]).map_err(internal)? == 0 {
        return Err(err("colleaguePayments.errors.notFound"));
    }
    Ok(())
}

/// Which payments to list (src/lib/colleague-payments.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColleaguePaymentFilter {
    /// One colleague (hex), or everyone.
    #[serde(default)]
    pub user_id: Option<String>,
    /// Paid at or after, unix milliseconds.
    pub from: i64,
    /// Paid before, unix milliseconds.
    pub to: i64,
}

/// What one colleague was paid in the period.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColleagueTotal {
    pub user_id: String,
    pub total: f64,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColleaguePaymentList {
    /// Newest first.
    pub payments: Vec<ColleaguePayment>,
    /// Each colleague paid, the most paid first.
    pub totals: Vec<ColleagueTotal>,
    pub total: f64,
}

/// The colleague whose payments the logged-in user asks for: anyone's with
/// COLLEAGUE_PAYMENTS_VIEW_ALL (None for everyone), else only their own.
fn visible_user(session: &SessionInfo, requested: Option<&str>) -> Result<Option<String>, Message> {
    let requested = requested.map(str::trim).filter(|id| !id.is_empty());
    if roles::can(session, COLLEAGUE_PAYMENTS_VIEW_ALL) {
        return Ok(requested.map(str::to_owned));
    }
    let own = requested.is_none_or(|id| id == session.user_id);
    if own && roles::can(session, COLLEAGUE_PAYMENTS_OWN) {
        Ok(Some(session.user_id.clone()))
    } else {
        Err(err("roles.errors.denied"))
    }
}

/// The payments of the period the logged-in user may see, with what each colleague was paid.
pub fn list(db: &Connection, session: &SessionInfo, filter: &ColleaguePaymentFilter) -> Result<ColleaguePaymentList, Message> {
    let user = visible_user(session, filter.user_id.as_deref())?
        .map(|id| parse_id(&id, "colleaguePayments.errors.colleagueNotFound"))
        .transpose()?;
    let values = params![user, filter.from, filter.to];
    let where_clause = "WHERE (?1 IS NULL OR user_id = ?1) AND paid_at >= ?2 AND paid_at < ?3";

    let mut statement = db
        .prepare(&format!("SELECT {COLUMNS} FROM colleague_payments {where_clause} ORDER BY paid_at DESC, created_at DESC"))
        .map_err(internal)?;
    let payments: Vec<ColleaguePayment> =
        statement.query_map(values, from_row).and_then(|rows| rows.collect()).map_err(internal)?;

    let mut statement = db
        .prepare(&format!(
            "SELECT user_id, sum(amount), count(*) FROM colleague_payments {where_clause}
             GROUP BY user_id ORDER BY 2 DESC"
        ))
        .map_err(internal)?;
    let totals: Vec<ColleagueTotal> = statement
        .query_map(values, |row| {
            Ok(ColleagueTotal { user_id: hex::encode(row.get::<_, Vec<u8>>(0)?), total: row.get(1)?, count: row.get(2)? })
        })
        .and_then(|rows| rows.collect())
        .map_err(internal)?;

    let total = totals.iter().map(|t| t.total).sum();
    Ok(ColleaguePaymentList { payments, totals, total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-colleague-payments-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[6u8; 32]).unwrap();
        for user in [1u8, 2] {
            db.execute(
                "INSERT INTO users (id, username, role, created_at) VALUES (?1, ?2, ?3, 0)",
                params![[user; 16], format!("user{user}"), ROLE_STAFF],
            )
            .unwrap();
        }
        db
    }

    fn session(user: u8, permissions: &[&str]) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
            username: format!("user{user}"),
            full_name: String::new(),
            role: ROLE_STAFF.into(),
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
        SessionInfo { role: ROLE_MANAGER.into(), permissions: roles::test_permissions(ROLE_MANAGER), ..session(9, &[]) }
    }

    fn input(user: u8, kind: &str, amount: f64, paid_at: i64) -> ColleaguePaymentInput {
        ColleaguePaymentInput {
            user_id: hex::encode([user; 16]),
            kind: kind.into(),
            amount,
            method: "accountTransfer".into(),
            paid_at,
            reference: String::new(),
            notes: String::new(),
        }
    }

    fn filter(user: Option<u8>) -> ColleaguePaymentFilter {
        ColleaguePaymentFilter { user_id: user.map(|u| hex::encode([u; 16])), from: 0, to: 1_000 }
    }

    #[test]
    fn records_and_totals_per_colleague() {
        let db = database("list");
        let manager = manager();
        let salary = save(&db, &manager, None, &input(1, "salary", 1_000.0, 100), 1).unwrap();
        save(&db, &manager, None, &input(1, "advance", 200.0, 200), 1).unwrap();
        save(&db, &manager, None, &input(2, "share", 3_000.0, 300), 1).unwrap();
        save(&db, &manager, None, &input(2, "bonus", 50.0, 5_000), 1).unwrap();

        let all = list(&db, &manager, &filter(None)).unwrap();
        assert_eq!(all.payments.iter().map(|p| p.paid_at).collect::<Vec<_>>(), [300, 200, 100], "outside the period: 5,000");
        let totals: Vec<_> = all.totals.iter().map(|t| (t.user_id.clone(), t.total, t.count)).collect();
        assert_eq!(totals, [(hex::encode([2u8; 16]), 3_000.0, 1), (hex::encode([1u8; 16]), 1_200.0, 2)]);
        assert_eq!(all.total, 4_200.0);
        assert_eq!(list(&db, &manager, &filter(Some(1))).unwrap().total, 1_200.0);

        let changed = save(&db, &manager, Some(&salary.id), &input(2, "salary", 1_500.0, 100), 2).unwrap();
        assert_eq!((changed.user_id, changed.amount, changed.recorded_by), (hex::encode([2u8; 16]), 1_500.0, manager.user_id));
        delete(&db, &salary.id).unwrap();
        assert_eq!(delete(&db, &salary.id).unwrap_err().key, "colleaguePayments.errors.notFound");
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let manager = manager();
        let key = |input: &ColleaguePaymentInput| save(&db, &manager, None, input, 1).unwrap_err().key;
        assert_eq!(key(&input(7, "salary", 1.0, 1)), "colleaguePayments.errors.colleagueNotFound");
        assert_eq!(key(&input(1, "gift", 1.0, 1)), "colleaguePayments.errors.invalidKind");
        assert_eq!(key(&input(1, "salary", 0.0, 1)), "payments.errors.invalidAmount");
        assert_eq!(key(&input(1, "salary", 1.0, 0)), "payments.errors.invalidDate");
        let mut bad = input(1, "salary", 1.0, 1);
        bad.method = "barter".into();
        assert_eq!(key(&bad), "payments.errors.invalidMethod");
    }

    #[test]
    fn a_colleague_sees_only_their_own_payments() {
        let db = database("access");
        let manager = manager();
        save(&db, &manager, None, &input(1, "salary", 1_000.0, 100), 1).unwrap();
        save(&db, &manager, None, &input(2, "salary", 2_000.0, 100), 1).unwrap();

        let own = session(1, &[COLLEAGUE_PAYMENTS_OWN]);
        assert_eq!(list(&db, &own, &filter(None)).unwrap().total, 1_000.0, "everyone means only them");
        assert_eq!(list(&db, &own, &filter(Some(1))).unwrap().total, 1_000.0);
        assert_eq!(list(&db, &own, &filter(Some(2))).unwrap_err().key, "roles.errors.denied");

        let nobody = session(1, &[roles::EXPENSES_VIEW]);
        assert_eq!(list(&db, &nobody, &filter(Some(1))).unwrap_err().key, "roles.errors.denied", "expenses do not show salaries");
        assert_eq!(list(&db, &session(1, &[COLLEAGUE_PAYMENTS_VIEW_ALL]), &filter(None)).unwrap().total, 3_000.0);
    }
}
