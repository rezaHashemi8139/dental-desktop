//! The clinic's running costs, apart from its suppliers' invoices (invoices.rs):
//! rent, bills, general purchases (tea, cleaning supplies...), repairs and
//! services. Each records how much, when, how, and optionally who was paid and a
//! tracking code, and can be put in a category the clinic makes.
//!
//! Financial data: kept in the local database only (localdb::LOCAL_ONLY_TABLES),
//! never sent to the server. Who may see and record them depends on their role
//! (roles.rs); only whoever recorded an expense, or a role allowed to manage all of
//! them, can change or delete it.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::paging;
use crate::patients::contains_pattern;
use crate::payments::{check_reference, is_valid_amount, METHODS};
use crate::roles::{self, EXPENSES_MANAGE_ALL};
use crate::secure;

const MAX_NAME_CHARS: usize = 200;
const MAX_NOTES_CHARS: usize = 1000;
/// Expenses per page of the list.

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str, not_found: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim()).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| err(not_found))
}

/// `text` trimmed, refused when empty or longer than `max` characters.
fn required_text(text: &str, max: usize) -> Result<&str, Message> {
    let text = text.trim();
    if text.is_empty() {
        return Err(err("expenses.errors.nameRequired"));
    }
    optional_text(text, max)
}

/// `text` trimmed, refused when longer than `max` characters.
pub(crate) fn optional_text(text: &str, max: usize) -> Result<&str, Message> {
    let text = text.trim();
    if text.chars().count() > max {
        return Err(err("patients.errors.tooLong").with("max", max));
    }
    Ok(text)
}

// ---------------------------------------------------------------------------
// Categories

/// A category of expenses that the clinic made.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: String,
    pub name: String,
}

/// Every category, by name.
pub fn list_categories(db: &Connection) -> Result<Vec<Category>, Message> {
    let mut statement = db.prepare("SELECT id, name FROM expense_categories ORDER BY name").map_err(internal)?;
    let rows = statement
        .query_map([], |row| Ok(Category { id: hex::encode(row.get::<_, Vec<u8>>(0)?), name: row.get(1)? }))
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Makes a category (no `id`), or renames one.
pub fn save_category(db: &Connection, id: Option<&str>, name: &str, now: i64) -> Result<Category, Message> {
    let name = required_text(name, MAX_NAME_CHARS)?;
    let target = match id {
        None => *secure::random_bytes::<16>(),
        Some(hex_id) => {
            let target = parse_id(hex_id, "expenses.errors.categoryNotFound")?;
            let exists: bool = db
                .query_row("SELECT EXISTS (SELECT 1 FROM expense_categories WHERE id = ?1)", [target], |row| row.get(0))
                .map_err(internal)?;
            if !exists {
                return Err(err("expenses.errors.categoryNotFound"));
            }
            target
        }
    };
    let taken: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM expense_categories WHERE name = ?1 AND id != ?2)",
            params![name, target],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if taken {
        return Err(err("expenses.errors.duplicateCategory"));
    }
    db.execute(
        "INSERT INTO expense_categories (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (id) DO UPDATE SET name = ?2, updated_at = ?3",
        params![target, name, now],
    )
    .map_err(internal)?;
    Ok(Category { id: hex::encode(target), name: name.to_owned() })
}

/// Deletes a category no expense is in.
pub fn delete_category(db: &Connection, id: &str) -> Result<(), Message> {
    let target = parse_id(id, "expenses.errors.categoryNotFound")?;
    let used: i64 = db
        .query_row("SELECT count(*) FROM expenses WHERE category_id = ?1", [target], |row| row.get(0))
        .map_err(internal)?;
    if used > 0 {
        return Err(err("expenses.errors.categoryInUse").with("count", used));
    }
    if db.execute("DELETE FROM expense_categories WHERE id = ?1", [target]).map_err(internal)? == 0 {
        return Err(err("expenses.errors.categoryNotFound"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Expenses

/// An expense as typed in its form (src/lib/expenses.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseInput {
    /// A category (hex), if any.
    #[serde(default)]
    pub category_id: Option<String>,
    pub title: String,
    /// Stored amount (src/i18n/currency.ts), always positive.
    pub amount: f64,
    /// One of payments::METHODS.
    pub method: String,
    /// Unix milliseconds.
    pub paid_at: i64,
    #[serde(default)]
    pub reference: String,
    /// Who was paid, e.g. a repair shop; empty if not given.
    #[serde(default)]
    pub payee: String,
    #[serde(default)]
    pub notes: String,
}

/// An expense as stored, sent to the frontend.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseRecord {
    pub id: String,
    pub category_id: Option<String>,
    /// Empty without a category.
    pub category_name: String,
    pub title: String,
    pub amount: f64,
    pub method: String,
    pub paid_at: i64,
    pub reference: String,
    pub payee: String,
    pub notes: String,
    /// Local user id (hex) of who recorded it.
    pub recorded_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

const COLUMNS: &str = "e.id, e.category_id, coalesce(c.name, ''), e.title, e.amount, e.method,
    e.paid_at, e.reference, e.payee, e.notes, e.recorded_by, e.created_at, e.updated_at";
const FROM: &str = "expenses e LEFT JOIN expense_categories c ON c.id = e.category_id";

fn from_row(row: &Row) -> rusqlite::Result<ExpenseRecord> {
    Ok(ExpenseRecord {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        category_id: row.get::<_, Option<Vec<u8>>>(1)?.map(hex::encode),
        category_name: row.get(2)?,
        title: row.get(3)?,
        amount: row.get(4)?,
        method: row.get(5)?,
        paid_at: row.get(6)?,
        reference: row.get(7)?,
        payee: row.get(8)?,
        notes: row.get(9)?,
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(10)?),
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn get(db: &Connection, id: &[u8]) -> Result<Option<ExpenseRecord>, Message> {
    db.query_row(&format!("SELECT {COLUMNS} FROM {FROM} WHERE e.id = ?1"), [id], from_row).optional().map_err(internal)
}

/// Checks that the logged-in user may change an expense recorded by `recorded_by`
/// (hex): whoever recorded it, or a role allowed to manage them all.
fn check_change(session: &SessionInfo, recorded_by: &str) -> Result<(), Message> {
    if recorded_by != session.user_id && !roles::can(session, EXPENSES_MANAGE_ALL) {
        return Err(err("expenses.errors.notAllowed"));
    }
    Ok(())
}

/// The category `input` puts the expense in, checked to exist.
fn category(db: &Connection, input: &ExpenseInput) -> Result<Option<[u8; 16]>, Message> {
    let Some(hex_id) = input.category_id.as_deref().filter(|id| !id.trim().is_empty()) else {
        return Ok(None);
    };
    let id = parse_id(hex_id, "expenses.errors.categoryNotFound")?;
    let exists: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM expense_categories WHERE id = ?1)", [id], |row| row.get(0))
        .map_err(internal)?;
    if !exists {
        return Err(err("expenses.errors.categoryNotFound"));
    }
    Ok(Some(id))
}

/// Records an expense (no `id`), or changes one.
pub fn save(db: &Connection, session: &SessionInfo, id: Option<&str>, input: &ExpenseInput, now: i64) -> Result<ExpenseRecord, Message> {
    let category = category(db, input)?;
    let title = required_text(&input.title, MAX_NAME_CHARS)?;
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
    let payee = optional_text(&input.payee, MAX_NAME_CHARS)?;
    let notes = optional_text(&input.notes, MAX_NOTES_CHARS)?;

    let tx = db.unchecked_transaction().map_err(internal)?;
    let target = match id {
        None => {
            let target = *secure::random_bytes::<16>();
            let recorded_by = parse_id(&session.user_id, "errors.unknown")?;
            tx.execute(
                "INSERT INTO expenses (id, category_id, title, amount, method, paid_at, reference, payee, notes, recorded_by,
                    created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                params![target, category, title, input.amount, method, input.paid_at, reference, payee, notes, recorded_by, now],
            )
            .map_err(internal)?;
            target
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "expenses.errors.notFound")?;
            let existing = get(&tx, &target)?.ok_or_else(|| err("expenses.errors.notFound"))?;
            check_change(session, &existing.recorded_by)?;
            tx.execute(
                "UPDATE expenses SET category_id = ?2, title = ?3, amount = ?4, method = ?5, paid_at = ?6,
                    reference = ?7, payee = ?8, notes = ?9, updated_at = ?10
                 WHERE id = ?1",
                params![target, category, title, input.amount, method, input.paid_at, reference, payee, notes, now],
            )
            .map_err(internal)?;
            target
        }
    };
    let saved = get(&tx, &target)?.ok_or_else(|| internal("saved expense not found"))?;
    tx.commit().map_err(internal)?;
    Ok(saved)
}

/// Deletes an expense for good (nothing to sync).
pub fn delete(db: &Connection, session: &SessionInfo, id: &str) -> Result<(), Message> {
    let target = parse_id(id, "expenses.errors.notFound")?;
    let existing = get(db, &target)?.ok_or_else(|| err("expenses.errors.notFound"))?;
    check_change(session, &existing.recorded_by)?;
    db.execute("DELETE FROM expenses WHERE id = ?1", [target]).map_err(internal)?;
    Ok(())
}

/// Which expenses to list (src/lib/expenses.ts). Every field narrows the list.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseFilter {
    #[serde(default)]
    pub category_id: Option<String>,
    /// Paid at or after, unix milliseconds.
    #[serde(default)]
    pub from: Option<i64>,
    /// Paid before, unix milliseconds.
    #[serde(default)]
    pub to: Option<i64>,
    /// Contained in the title, payee or notes; empty for all.
    #[serde(default)]
    pub query: String,
    /// From 1; 0 means 1.
    #[serde(default)]
    pub page: u32,
    /// Rows per page (paging.rs).
    #[serde(default)]
    pub page_size: u32,
}

/// One page of the expense list, with the count and sum of every matching expense.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpensePage {
    /// Newest first.
    pub expenses: Vec<ExpenseRecord>,
    pub total: i64,
    pub sum: f64,
    pub page_size: i64,
}

fn optional_id(hex_id: &Option<String>) -> Result<Option<Vec<u8>>, Message> {
    match hex_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        None => Ok(None),
        Some(id) => hex::decode(id).map(Some).map_err(|_| err("expenses.errors.notFound")),
    }
}

pub fn list(db: &Connection, filter: &ExpenseFilter) -> Result<ExpensePage, Message> {
    let where_clause = "WHERE (?1 IS NULL OR e.category_id = ?1) AND (?2 IS NULL OR e.paid_at >= ?2) AND (?3 IS NULL OR e.paid_at < ?3)
        AND (?4 = '%%' OR e.title LIKE ?4 ESCAPE '\\' OR e.payee LIKE ?4 ESCAPE '\\' OR e.notes LIKE ?4 ESCAPE '\\')";
    let category = optional_id(&filter.category_id)?;
    let pattern = contains_pattern(filter.query.trim());
    let values = params![category, filter.from, filter.to, pattern];

    let (total, sum): (i64, f64) = db
        .query_row(&format!("SELECT count(*), coalesce(sum(e.amount), 0) FROM {FROM} {where_clause}"), values, |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(internal)?;
    let (limit, offset) = paging::limits(filter.page, filter.page_size);
    let mut statement = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM} {where_clause}
             ORDER BY e.paid_at DESC, e.created_at DESC LIMIT ?5 OFFSET ?6"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(params![category, filter.from, filter.to, pattern, limit, offset], from_row)
        .map_err(internal)?;
    let expenses = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    Ok(ExpensePage { expenses, total, sum, page_size: limit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-expenses-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[5u8; 32]).unwrap()
    }

    fn session(user: u8, role: &str) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
            username: format!("user{user}"),
            full_name: String::new(),
            role: role.into(),
            permissions: crate::roles::test_permissions(role),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    fn input(title: &str, amount: f64, paid_at: i64) -> ExpenseInput {
        ExpenseInput {
            category_id: None,
            title: title.into(),
            amount,
            method: "cash".into(),
            paid_at,
            reference: String::new(),
            payee: String::new(),
            notes: String::new(),
        }
    }

    #[test]
    fn records_lists_and_filters() {
        let db = database("list");
        let user = session(1, ROLE_MANAGER);
        let food = save_category(&db, None, " Food ", 1).unwrap();
        assert_eq!(food.name, "Food");

        let mut purchase = input(" Tea ", 300_000.0, 100);
        purchase.category_id = Some(food.id.clone());
        let first = save(&db, &user, None, &purchase, 1).unwrap();
        assert_eq!((first.title.as_str(), first.category_name.as_str()), ("Tea", "Food"));
        let mut repair = input("Chair repair", 2_000_000.0, 200);
        repair.payee = " Pars Service ".into();
        let second = save(&db, &user, None, &repair, 2).unwrap();
        assert_eq!(second.payee, "Pars Service");

        let all = list(&db, &ExpenseFilter::default()).unwrap();
        assert_eq!(all.expenses.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), [second.id.as_str(), first.id.as_str()]);
        assert_eq!((all.total, all.sum), (2, 2_300_000.0));

        let ranged = list(&db, &ExpenseFilter { from: Some(150), to: Some(300), ..Default::default() }).unwrap();
        assert_eq!(ranged.expenses[0].id, second.id);
        let searched = list(&db, &ExpenseFilter { query: "pars".into(), ..Default::default() }).unwrap();
        assert_eq!(searched.total, 1, "payee matches");
        let in_category = list(&db, &ExpenseFilter { category_id: Some(food.id.clone()), ..Default::default() }).unwrap();
        assert_eq!(in_category.total, 1);

        assert_eq!(delete_category(&db, &food.id).unwrap_err().key, "expenses.errors.categoryInUse");
        delete(&db, &user, &first.id).unwrap();
        delete_category(&db, &food.id).unwrap();
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let user = session(1, ROLE_MANAGER);
        let key = |input: &ExpenseInput| save(&db, &user, None, input, 1).unwrap_err().key;
        assert_eq!(key(&input(" ", 1.0, 1)), "expenses.errors.nameRequired");
        assert_eq!(key(&input("Tea", 0.0, 1)), "payments.errors.invalidAmount");
        assert_eq!(key(&input("Tea", 1.0, 0)), "payments.errors.invalidDate");
        let mut bad = input("Tea", 1.0, 1);
        bad.method = "barter".into();
        assert_eq!(key(&bad), "payments.errors.invalidMethod");

        let mut unknown = input("Tea", 1.0, 1);
        unknown.category_id = Some(hex::encode([9u8; 16]));
        assert_eq!(key(&unknown), "expenses.errors.categoryNotFound");
        save_category(&db, None, "Repairs", 1).unwrap();
        assert_eq!(save_category(&db, None, "Repairs", 2).unwrap_err().key, "expenses.errors.duplicateCategory");
    }

    #[test]
    fn only_the_recorder_or_a_manager_changes_an_expense() {
        let db = database("access");
        let mut granted = session(1, ROLE_STAFF);
        granted.permissions = vec![crate::roles::EXPENSES_VIEW.into(), crate::roles::EXPENSES_RECORD.into()];
        let mut other = granted.clone();
        other.user_id = hex::encode([2u8; 16]);
        let manager = session(3, ROLE_MANAGER);
        let saved = save(&db, &granted, None, &input("Tea", 1.0, 1), 1).unwrap();

        assert_eq!(save(&db, &other, Some(&saved.id), &input("Tea", 2.0, 1), 2).unwrap_err().key, "expenses.errors.notAllowed");
        assert_eq!(delete(&db, &other, &saved.id).unwrap_err().key, "expenses.errors.notAllowed");
        assert_eq!(save(&db, &manager, Some(&saved.id), &input("Tea", 2.0, 1), 3).unwrap().recorded_by, granted.user_id);
        delete(&db, &granted, &saved.id).unwrap();
    }
}
