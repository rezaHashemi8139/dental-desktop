//! The clinic's own expenses, apart from its suppliers' invoices (invoices.rs):
//! payments of recurring expenses (rent, electricity...), general purchases (tea,
//! cleaning supplies...) and services (repairs, maintenance...). Each records how
//! much, when, how, and optionally who was paid and a tracking code. Purchases and
//! services can be put in categories the clinic makes; a recurring expense is
//! defined once, with how often it is due, and each payment of it is an expense.
//!
//! Financial data: kept in the local database only (localdb::LOCAL_ONLY_TABLES),
//! never sent to the server. Who may see and record them depends on their role
//! (roles.rs); only whoever recorded an expense, or a role allowed to manage all of
//! them, can change or delete it.

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::message::Message;
use crate::patients::contains_pattern;
use crate::payments::{check_reference, is_valid_amount, MAX_AMOUNT, METHODS};
use crate::roles::{self, EXPENSES_MANAGE_ALL};
use crate::secure;

pub const SECTION_RECURRING: &str = "recurring";
pub const SECTION_PURCHASE: &str = "purchase";
pub const SECTION_SERVICE: &str = "service";
/// The kinds of expense (EXPENSE_SECTIONS in src/lib/expenses.ts).
pub const SECTIONS: &[&str] = &[SECTION_RECURRING, SECTION_PURCHASE, SECTION_SERVICE];
/// Sections whose expenses can be put in the clinic's own categories.
pub const CATEGORY_SECTIONS: &[&str] = &[SECTION_PURCHASE, SECTION_SERVICE];
/// How often a recurring expense is due: every `interval_count` of these.
pub const INTERVAL_UNITS: &[&str] = &["day", "week", "month", "year"];

const MAX_NAME_CHARS: usize = 200;
const MAX_NOTES_CHARS: usize = 1000;
const MAX_INTERVAL_COUNT: i64 = 999;
/// Expenses per page of the list.
const PAGE_SIZE: i64 = 50;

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
fn optional_text(text: &str, max: usize) -> Result<&str, Message> {
    let text = text.trim();
    if text.chars().count() > max {
        return Err(err("patients.errors.tooLong").with("max", max));
    }
    Ok(text)
}

// ---------------------------------------------------------------------------
// Categories

/// A category of purchases or services that the clinic made.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: String,
    pub section: String,
    pub name: String,
}

/// Every category, by section and name.
pub fn list_categories(db: &Connection) -> Result<Vec<Category>, Message> {
    let mut statement =
        db.prepare("SELECT id, section, name FROM expense_categories ORDER BY section, name").map_err(internal)?;
    let rows = statement
        .query_map([], |row| {
            Ok(Category { id: hex::encode(row.get::<_, Vec<u8>>(0)?), section: row.get(1)?, name: row.get(2)? })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// Makes a category in `section` (no `id`), or renames one: it stays in its section.
pub fn save_category(db: &Connection, id: Option<&str>, section: &str, name: &str, now: i64) -> Result<Category, Message> {
    let name = required_text(name, MAX_NAME_CHARS)?;
    let (target, section) = match id {
        None => {
            if !CATEGORY_SECTIONS.contains(&section) {
                return Err(err("expenses.errors.invalidSection"));
            }
            (*secure::random_bytes::<16>(), section.to_owned())
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "expenses.errors.categoryNotFound")?;
            let section: String = db
                .query_row("SELECT section FROM expense_categories WHERE id = ?1", [target], |row| row.get(0))
                .optional()
                .map_err(internal)?
                .ok_or_else(|| err("expenses.errors.categoryNotFound"))?;
            (target, section)
        }
    };
    let taken: bool = db
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM expense_categories WHERE section = ?1 AND name = ?2 AND id != ?3)",
            params![section, name, target],
            |row| row.get(0),
        )
        .map_err(internal)?;
    if taken {
        return Err(err("expenses.errors.duplicateCategory"));
    }
    db.execute(
        "INSERT INTO expense_categories (id, section, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT (id) DO UPDATE SET name = ?3, updated_at = ?4",
        params![target, section, name, now],
    )
    .map_err(internal)?;
    Ok(Category { id: hex::encode(target), section, name: name.to_owned() })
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
// Recurring expenses

/// A recurring expense as typed in its form (src/lib/expenses.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringInput {
    pub name: String,
    /// The usual stored amount, suggested for each payment; 0 if it varies.
    pub amount: f64,
    /// One of INTERVAL_UNITS.
    pub interval_unit: String,
    pub interval_count: i64,
    #[serde(default)]
    pub notes: String,
}

/// A recurring expense, with what was paid for it so far.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recurring {
    pub id: String,
    pub name: String,
    pub amount: f64,
    pub interval_unit: String,
    pub interval_count: i64,
    pub notes: String,
    /// No longer paid: hidden from new payments, its history kept.
    pub archived: bool,
    /// When it was last paid, unix milliseconds; None if never.
    pub last_paid_at: Option<i64>,
    pub paid_total: f64,
    pub payment_count: i64,
}

/// Every recurring expense: those in use first, then by name.
pub fn list_recurring(db: &Connection) -> Result<Vec<Recurring>, Message> {
    let mut statement = db
        .prepare(
            "SELECT r.id, r.name, r.amount, r.interval_unit, r.interval_count, r.notes, r.archived_at IS NOT NULL,
                max(e.paid_at), coalesce(sum(e.amount), 0), count(e.id)
             FROM recurring_expenses r LEFT JOIN expenses e ON e.recurring_id = r.id
             GROUP BY r.id ORDER BY r.archived_at IS NOT NULL, r.name",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map([], |row| {
            Ok(Recurring {
                id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                name: row.get(1)?,
                amount: row.get(2)?,
                interval_unit: row.get(3)?,
                interval_count: row.get(4)?,
                notes: row.get(5)?,
                archived: row.get(6)?,
                last_paid_at: row.get(7)?,
                paid_total: row.get(8)?,
                payment_count: row.get(9)?,
            })
        })
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

fn find_recurring(db: &Connection, id: &[u8]) -> Result<Recurring, Message> {
    list_recurring(db)?
        .into_iter()
        .find(|r| r.id == hex::encode(id))
        .ok_or_else(|| err("expenses.errors.recurringNotFound"))
}

/// Defines a recurring expense (no `id`), or changes one. Its payments keep their own amounts.
pub fn save_recurring(db: &Connection, id: Option<&str>, input: &RecurringInput, now: i64) -> Result<Recurring, Message> {
    let name = required_text(&input.name, MAX_NAME_CHARS)?;
    if !(input.amount.is_finite() && (0.0..=MAX_AMOUNT).contains(&input.amount)) {
        return Err(err("payments.errors.invalidAmount"));
    }
    let unit = input.interval_unit.trim();
    if !INTERVAL_UNITS.contains(&unit) || !(1..=MAX_INTERVAL_COUNT).contains(&input.interval_count) {
        return Err(err("expenses.errors.invalidInterval"));
    }
    let notes = optional_text(&input.notes, MAX_NOTES_CHARS)?;
    let target = match id {
        None => *secure::random_bytes::<16>(),
        Some(hex_id) => {
            let target = parse_id(hex_id, "expenses.errors.recurringNotFound")?;
            find_recurring(db, &target)?;
            target
        }
    };
    db.execute(
        "INSERT INTO recurring_expenses (id, name, amount, interval_unit, interval_count, notes, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
         ON CONFLICT (id) DO UPDATE SET name = ?2, amount = ?3, interval_unit = ?4, interval_count = ?5,
            notes = ?6, updated_at = ?7",
        params![target, name, input.amount, unit, input.interval_count, notes, now],
    )
    .map_err(internal)?;
    find_recurring(db, &target)
}

/// Stops offering a recurring expense for new payments (`archived`), or offers it again.
pub fn set_recurring_archived(db: &Connection, id: &str, archived: bool, now: i64) -> Result<Recurring, Message> {
    let target = parse_id(id, "expenses.errors.recurringNotFound")?;
    let archived_at = archived.then_some(now);
    db.execute(
        "UPDATE recurring_expenses SET archived_at = ?2, updated_at = ?3 WHERE id = ?1",
        params![target, archived_at, now],
    )
    .map_err(internal)?;
    find_recurring(db, &target)
}

// ---------------------------------------------------------------------------
// Expenses

/// An expense as typed in its form (src/lib/expenses.ts).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseInput {
    /// One of SECTIONS.
    pub section: String,
    /// A category of `section` (hex); only for CATEGORY_SECTIONS.
    #[serde(default)]
    pub category_id: Option<String>,
    /// The recurring expense paid (hex); required for, and only for, SECTION_RECURRING.
    #[serde(default)]
    pub recurring_id: Option<String>,
    /// Empty for a payment of a recurring expense: its name is used.
    #[serde(default)]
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
    pub section: String,
    pub category_id: Option<String>,
    /// Empty without a category.
    pub category_name: String,
    pub recurring_id: Option<String>,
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

const COLUMNS: &str = "e.id, e.section, e.category_id, coalesce(c.name, ''), e.recurring_id, e.title, e.amount, e.method,
    e.paid_at, e.reference, e.payee, e.notes, e.recorded_by, e.created_at, e.updated_at";
const FROM: &str = "expenses e LEFT JOIN expense_categories c ON c.id = e.category_id";

fn from_row(row: &Row) -> rusqlite::Result<ExpenseRecord> {
    let hex_id = |index: usize| row.get::<_, Option<Vec<u8>>>(index).map(|id| id.map(hex::encode));
    Ok(ExpenseRecord {
        id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        section: row.get(1)?,
        category_id: hex_id(2)?,
        category_name: row.get(3)?,
        recurring_id: hex_id(4)?,
        title: row.get(5)?,
        amount: row.get(6)?,
        method: row.get(7)?,
        paid_at: row.get(8)?,
        reference: row.get(9)?,
        payee: row.get(10)?,
        notes: row.get(11)?,
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(12)?),
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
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

/// The category and recurring expense `input` refers to, checked against its
/// section, and its title (a recurring expense's name when left empty).
fn links(db: &Connection, input: &ExpenseInput) -> Result<(Option<[u8; 16]>, Option<[u8; 16]>, String), Message> {
    let section = input.section.as_str();
    let recurring = input.recurring_id.as_deref().filter(|id| !id.trim().is_empty());
    let category = input.category_id.as_deref().filter(|id| !id.trim().is_empty());
    if section == SECTION_RECURRING {
        let id = parse_id(recurring.ok_or_else(|| err("expenses.errors.recurringNotFound"))?, "expenses.errors.recurringNotFound")?;
        let name = find_recurring(db, &id)?.name;
        let title = if input.title.trim().is_empty() { name } else { input.title.clone() };
        return Ok((None, Some(id), title));
    }
    if recurring.is_some() {
        return Err(err("expenses.errors.recurringNotFound"));
    }
    let category = match category {
        None => None,
        Some(hex_id) => {
            let id = parse_id(hex_id, "expenses.errors.categoryNotFound")?;
            let same_section: bool = db
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM expense_categories WHERE id = ?1 AND section = ?2)",
                    params![id, section],
                    |row| row.get(0),
                )
                .map_err(internal)?;
            if !same_section {
                return Err(err("expenses.errors.categoryNotFound"));
            }
            Some(id)
        }
    };
    Ok((category, None, input.title.clone()))
}

/// Records an expense (no `id`), or changes one. It stays in its section.
pub fn save(db: &Connection, session: &SessionInfo, id: Option<&str>, input: &ExpenseInput, now: i64) -> Result<ExpenseRecord, Message> {
    let section = input.section.as_str();
    if !SECTIONS.contains(&section) {
        return Err(err("expenses.errors.invalidSection"));
    }
    let (category, recurring, title) = links(db, input)?;
    let title = required_text(&title, MAX_NAME_CHARS)?;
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
                "INSERT INTO expenses (id, section, category_id, recurring_id, title, amount, method, paid_at, reference,
                    payee, notes, recorded_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                params![target, section, category, recurring, title, input.amount, method, input.paid_at, reference, payee, notes, recorded_by, now],
            )
            .map_err(internal)?;
            target
        }
        Some(hex_id) => {
            let target = parse_id(hex_id, "expenses.errors.notFound")?;
            let existing = get(&tx, &target)?.ok_or_else(|| err("expenses.errors.notFound"))?;
            check_change(session, &existing.recorded_by)?;
            if existing.section != section {
                return Err(err("expenses.errors.notFound"));
            }
            tx.execute(
                "UPDATE expenses SET category_id = ?2, recurring_id = ?3, title = ?4, amount = ?5, method = ?6, paid_at = ?7,
                    reference = ?8, payee = ?9, notes = ?10, updated_at = ?11
                 WHERE id = ?1",
                params![target, category, recurring, title, input.amount, method, input.paid_at, reference, payee, notes, now],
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
    pub section: Option<String>,
    #[serde(default)]
    pub category_id: Option<String>,
    #[serde(default)]
    pub recurring_id: Option<String>,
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
    let where_clause = "WHERE (?1 IS NULL OR e.section = ?1) AND (?2 IS NULL OR e.category_id = ?2)
        AND (?3 IS NULL OR e.recurring_id = ?3) AND (?4 IS NULL OR e.paid_at >= ?4) AND (?5 IS NULL OR e.paid_at < ?5)
        AND (?6 = '%%' OR e.title LIKE ?6 ESCAPE '\\' OR e.payee LIKE ?6 ESCAPE '\\' OR e.notes LIKE ?6 ESCAPE '\\')";
    let section = filter.section.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (category, recurring) = (optional_id(&filter.category_id)?, optional_id(&filter.recurring_id)?);
    let pattern = contains_pattern(filter.query.trim());
    let values = params![section, category, recurring, filter.from, filter.to, pattern];

    let (total, sum): (i64, f64) = db
        .query_row(&format!("SELECT count(*), coalesce(sum(e.amount), 0) FROM {FROM} {where_clause}"), values, |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(internal)?;
    let offset = (i64::from(filter.page.max(1)) - 1) * PAGE_SIZE;
    let mut statement = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM} {where_clause}
             ORDER BY e.paid_at DESC, e.created_at DESC LIMIT ?7 OFFSET ?8"
        ))
        .map_err(internal)?;
    let rows = statement
        .query_map(params![section, category, recurring, filter.from, filter.to, pattern, PAGE_SIZE, offset], from_row)
        .map_err(internal)?;
    let expenses = rows.collect::<rusqlite::Result<_>>().map_err(internal)?;
    Ok(ExpensePage { expenses, total, sum, page_size: PAGE_SIZE })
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

    fn input(section: &str, title: &str, amount: f64, paid_at: i64) -> ExpenseInput {
        ExpenseInput {
            section: section.into(),
            category_id: None,
            recurring_id: None,
            title: title.into(),
            amount,
            method: "cash".into(),
            paid_at,
            reference: String::new(),
            payee: String::new(),
            notes: String::new(),
        }
    }

    fn rent() -> RecurringInput {
        RecurringInput { name: " Rent ".into(), amount: 50_000_000.0, interval_unit: "month".into(), interval_count: 1, notes: String::new() }
    }

    #[test]
    fn records_lists_and_filters() {
        let db = database("list");
        let user = session(1, ROLE_MANAGER);
        let tea = save_category(&db, None, SECTION_PURCHASE, " Food ", 1).unwrap();
        assert_eq!(tea.name, "Food");

        let mut purchase = input(SECTION_PURCHASE, " Tea ", 300_000.0, 100);
        purchase.category_id = Some(tea.id.clone());
        let first = save(&db, &user, None, &purchase, 1).unwrap();
        assert_eq!((first.title.as_str(), first.category_name.as_str()), ("Tea", "Food"));
        let mut repair = input(SECTION_SERVICE, "Chair repair", 2_000_000.0, 200);
        repair.payee = " Pars Service ".into();
        let second = save(&db, &user, None, &repair, 2).unwrap();
        assert_eq!(second.payee, "Pars Service");

        let all = list(&db, &ExpenseFilter::default()).unwrap();
        assert_eq!(all.expenses.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), [second.id.as_str(), first.id.as_str()]);
        assert_eq!((all.total, all.sum), (2, 2_300_000.0));

        let purchases = list(&db, &ExpenseFilter { section: Some(SECTION_PURCHASE.into()), ..Default::default() }).unwrap();
        assert_eq!(purchases.total, 1);
        let ranged = list(&db, &ExpenseFilter { from: Some(150), to: Some(300), ..Default::default() }).unwrap();
        assert_eq!(ranged.expenses[0].id, second.id);
        let searched = list(&db, &ExpenseFilter { query: "pars".into(), ..Default::default() }).unwrap();
        assert_eq!(searched.total, 1, "payee matches");
        let in_category = list(&db, &ExpenseFilter { category_id: Some(tea.id.clone()), ..Default::default() }).unwrap();
        assert_eq!(in_category.total, 1);

        assert_eq!(delete_category(&db, &tea.id).unwrap_err().key, "expenses.errors.categoryInUse");
        delete(&db, &user, &first.id).unwrap();
        delete_category(&db, &tea.id).unwrap();
    }

    #[test]
    fn recurring_payments_take_the_name_and_add_up() {
        let db = database("recurring");
        let user = session(1, ROLE_MANAGER);
        let defined = save_recurring(&db, None, &rent(), 1).unwrap();
        assert_eq!((defined.name.as_str(), defined.last_paid_at, defined.payment_count), ("Rent", None, 0));

        let mut payment = input(SECTION_RECURRING, "", 50_000_000.0, 1000);
        payment.recurring_id = Some(defined.id.clone());
        assert_eq!(save(&db, &user, None, &payment, 2).unwrap().title, "Rent");
        payment.paid_at = 2000;
        payment.amount = 55_000_000.0;
        save(&db, &user, None, &payment, 3).unwrap();

        let listed = &list_recurring(&db).unwrap()[0];
        assert_eq!((listed.last_paid_at, listed.paid_total, listed.payment_count), (Some(2000), 105_000_000.0, 2));
        let history = list(&db, &ExpenseFilter { recurring_id: Some(defined.id.clone()), ..Default::default() }).unwrap();
        assert_eq!(history.total, 2);

        assert!(set_recurring_archived(&db, &defined.id, true, 4).unwrap().archived);
        assert!(!set_recurring_archived(&db, &defined.id, false, 5).unwrap().archived);

        // A recurring payment needs its recurring expense; other sections may not have one.
        payment.recurring_id = None;
        assert_eq!(save(&db, &user, None, &payment, 6).unwrap_err().key, "expenses.errors.recurringNotFound");
        let mut purchase = input(SECTION_PURCHASE, "Tea", 1.0, 1);
        purchase.recurring_id = Some(defined.id);
        assert_eq!(save(&db, &user, None, &purchase, 6).unwrap_err().key, "expenses.errors.recurringNotFound");
    }

    #[test]
    fn checks_input() {
        let db = database("checks");
        let user = session(1, ROLE_MANAGER);
        let key = |input: &ExpenseInput| save(&db, &user, None, input, 1).unwrap_err().key;
        assert_eq!(key(&input("loan", "X", 1.0, 1)), "expenses.errors.invalidSection");
        assert_eq!(key(&input(SECTION_PURCHASE, " ", 1.0, 1)), "expenses.errors.nameRequired");
        assert_eq!(key(&input(SECTION_PURCHASE, "Tea", 0.0, 1)), "payments.errors.invalidAmount");
        assert_eq!(key(&input(SECTION_PURCHASE, "Tea", 1.0, 0)), "payments.errors.invalidDate");
        let mut bad = input(SECTION_PURCHASE, "Tea", 1.0, 1);
        bad.method = "barter".into();
        assert_eq!(key(&bad), "payments.errors.invalidMethod");

        // A category of another section does not fit.
        let service = save_category(&db, None, SECTION_SERVICE, "Repairs", 1).unwrap();
        let mut misplaced = input(SECTION_PURCHASE, "Tea", 1.0, 1);
        misplaced.category_id = Some(service.id);
        assert_eq!(key(&misplaced), "expenses.errors.categoryNotFound");
        assert_eq!(save_category(&db, None, SECTION_SERVICE, "Repairs", 2).unwrap_err().key, "expenses.errors.duplicateCategory");
        assert_eq!(save_category(&db, None, SECTION_RECURRING, "X", 2).unwrap_err().key, "expenses.errors.invalidSection");

        let mut weekly = rent();
        weekly.interval_count = 0;
        assert_eq!(save_recurring(&db, None, &weekly, 1).unwrap_err().key, "expenses.errors.invalidInterval");
        weekly.interval_count = 2;
        weekly.interval_unit = "fortnight".into();
        assert_eq!(save_recurring(&db, None, &weekly, 1).unwrap_err().key, "expenses.errors.invalidInterval");
    }

    #[test]
    fn only_the_recorder_or_a_manager_changes_an_expense() {
        let db = database("access");
        let mut granted = session(1, ROLE_STAFF);
        granted.permissions = vec![crate::roles::EXPENSES_VIEW.into(), crate::roles::EXPENSES_RECORD.into()];
        let mut other = granted.clone();
        other.user_id = hex::encode([2u8; 16]);
        let manager = session(3, ROLE_MANAGER);
        let saved = save(&db, &granted, None, &input(SECTION_PURCHASE, "Tea", 1.0, 1), 1).unwrap();

        assert_eq!(save(&db, &other, Some(&saved.id), &input(SECTION_PURCHASE, "Tea", 2.0, 1), 2).unwrap_err().key, "expenses.errors.notAllowed");
        assert_eq!(delete(&db, &other, &saved.id).unwrap_err().key, "expenses.errors.notAllowed");
        assert_eq!(save(&db, &manager, Some(&saved.id), &input(SECTION_PURCHASE, "Tea", 2.0, 1), 3).unwrap().recorded_by, granted.user_id);
        // An expense stays in its section.
        assert_eq!(save(&db, &granted, Some(&saved.id), &input(SECTION_SERVICE, "Tea", 2.0, 1), 4).unwrap_err().key, "expenses.errors.notFound");
        delete(&db, &granted, &saved.id).unwrap();
    }
}
