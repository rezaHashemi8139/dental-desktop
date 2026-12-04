//! The expenses dashboard: the money the clinic paid in a period, per kind of
//! expense (expenses.rs) and per kind of supplier invoice (invoices.rs, counted by
//! their payments), what it still owes its suppliers, and the latest payments.
//!
//! Financial data: read from local-only tables, never sent anywhere.

use rusqlite::{params, Connection};
use serde::Serialize;

use crate::invoices::{self, round_money, SupplierBalance};
use crate::message::Message;
use crate::expenses;

/// Payments listed as the latest.
const RECENT_COUNT: i64 = 10;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// What was paid in one section (expenses::SECTIONS, then invoices::SECTIONS).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionTotal {
    pub section: String,
    pub total: f64,
    pub count: i64,
}

/// One payment: an expense, or a payment of a supplier's invoice.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPayment {
    pub id: String,
    pub section: String,
    /// The expense's title, or the supplier's name.
    pub title: String,
    pub amount: f64,
    pub method: String,
    pub paid_at: i64,
    /// The invoice paid (hex), for a payment of an invoice.
    pub invoice_id: Option<String>,
    pub invoice_number: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Everything paid in the period.
    pub total: f64,
    /// Every section, in order, even with nothing paid.
    pub sections: Vec<SectionTotal>,
    /// What the clinic owes its suppliers now, over every period.
    pub outstanding: f64,
    /// Suppliers still owed something, the most owed first.
    pub owed_suppliers: Vec<SupplierBalance>,
    /// The latest payments of the period, newest first.
    pub recent: Vec<RecentPayment>,
}

/// Payments of the period [from, to) (unix milliseconds) and what is owed now.
pub fn summary(db: &Connection, from: i64, to: i64) -> Result<Summary, Message> {
    let mut paid = db
        .prepare(
            "SELECT section, sum(amount), count(*) FROM expenses WHERE paid_at >= ?1 AND paid_at < ?2 GROUP BY section
             UNION ALL
             SELECT i.section, sum(p.amount), count(*) FROM invoice_payments p JOIN invoices i ON i.id = p.invoice_id
             WHERE p.paid_at >= ?1 AND p.paid_at < ?2 GROUP BY i.section",
        )
        .map_err(internal)?;
    let paid: Vec<(String, f64, i64)> = paid
        .query_map(params![from, to], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .and_then(|rows| rows.collect())
        .map_err(internal)?;
    let sections: Vec<SectionTotal> = expenses::SECTIONS
        .iter()
        .chain(invoices::SECTIONS)
        .map(|section| {
            let (total, count) = paid.iter().filter(|(s, ..)| s == section).fold((0.0, 0), |(t, c), (_, total, count)| (t + total, c + count));
            SectionTotal { section: (*section).to_owned(), total: round_money(total), count }
        })
        .collect();

    let owed_suppliers: Vec<SupplierBalance> =
        invoices::supplier_balances(db)?.into_iter().filter(|balance| balance.outstanding > 0.0).collect();

    let mut recent = db
        .prepare(
            "SELECT id, section, title, amount, method, paid_at, NULL, NULL FROM expenses
             WHERE paid_at >= ?1 AND paid_at < ?2
             UNION ALL
             SELECT p.id, i.section, coalesce(s.name, ''), p.amount, p.method, p.paid_at, i.id, i.number
             FROM invoice_payments p JOIN invoices i ON i.id = p.invoice_id LEFT JOIN suppliers s ON s.id = i.supplier_id
             WHERE p.paid_at >= ?1 AND p.paid_at < ?2
             ORDER BY 6 DESC LIMIT ?3",
        )
        .map_err(internal)?;
    let recent = recent
        .query_map(params![from, to, RECENT_COUNT], |row| {
            Ok(RecentPayment {
                id: hex::encode(row.get::<_, Vec<u8>>(0)?),
                section: row.get(1)?,
                title: row.get(2)?,
                amount: row.get(3)?,
                method: row.get(4)?,
                paid_at: row.get(5)?,
                invoice_id: row.get::<_, Option<Vec<u8>>>(6)?.map(hex::encode),
                invoice_number: row.get(7)?,
            })
        })
        .and_then(|rows| rows.collect())
        .map_err(internal)?;

    Ok(Summary {
        total: round_money(sections.iter().map(|s| s.total).sum()),
        outstanding: round_money(owed_suppliers.iter().map(|b| b.outstanding).sum()),
        sections,
        owed_suppliers,
        recent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::SessionInfo;
    use crate::expenses::{ExpenseInput, SECTION_PURCHASE};
    use crate::invoices::{InvoiceInput, ItemInput, PaymentInput, SECTION_COLLABORATIONS};
    use crate::localdb::{self, ROLE_MANAGER};
    use crate::roles;
    use crate::suppliers::{self, SupplierInput};

    #[test]
    fn totals_per_section_and_what_is_owed() {
        let dir = std::env::temp_dir().join(format!("dental-expense-summary-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[8u8; 32]).unwrap();
        let session = SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: "manager".into(),
            full_name: String::new(),
            role: ROLE_MANAGER.into(),
            permissions: roles::test_permissions(ROLE_MANAGER),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        };
        let expense = |amount: f64, paid_at: i64| ExpenseInput {
            section: SECTION_PURCHASE.into(),
            category_id: None,
            recurring_id: None,
            title: "Tea".into(),
            amount,
            method: "cash".into(),
            paid_at,
            reference: String::new(),
            payee: String::new(),
            notes: String::new(),
        };
        expenses::save(&db, &session, None, &expense(100.0, 10), 1).unwrap();
        expenses::save(&db, &session, None, &expense(50.0, 5_000), 1).unwrap();

        let lab = SupplierInput { kind: suppliers::KIND_WORKSHOP.into(), name: "Lab".into(), mobile: String::new(), landline: String::new(), address: String::new(), city_id: 0, notes: String::new() };
        let lab = suppliers::save(&db, None, &lab, 1).unwrap();
        let invoice = InvoiceInput {
            section: SECTION_COLLABORATIONS.into(),
            supplier_id: lab.id.clone(),
            issued_at: 10,
            notes: String::new(),
            items: vec![ItemInput { name: "Crown".into(), unit: String::new(), quantity: 2.0, unit_price: 1_000.0 }],
        };
        let invoice = invoices::save(&db, &session, None, &invoice, 1).unwrap();
        let payment = PaymentInput { invoice_id: invoice.id.clone(), amount: 700.0, method: "pos".into(), paid_at: 20, reference: String::new(), notes: String::new() };
        invoices::save_payment(&db, &session, None, &payment, 2).unwrap();

        let summary = summary(&db, 0, 1_000).unwrap();
        assert_eq!(summary.total, 800.0, "the purchase at 5,000 is outside the period");
        let purchases = summary.sections.iter().find(|s| s.section == SECTION_PURCHASE).unwrap();
        assert_eq!((purchases.total, purchases.count), (100.0, 1));
        let collaborations = summary.sections.iter().find(|s| s.section == SECTION_COLLABORATIONS).unwrap();
        assert_eq!(collaborations.total, 700.0);
        assert_eq!(summary.sections.len(), 5);
        assert_eq!((summary.outstanding, summary.owed_suppliers[0].supplier_name.as_str()), (1_300.0, "Lab"));
        assert_eq!(summary.recent.iter().map(|p| p.amount).collect::<Vec<_>>(), [700.0, 100.0]);
        assert_eq!(summary.recent[0].invoice_number, Some(1));
    }
}
