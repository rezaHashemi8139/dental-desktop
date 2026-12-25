//! The treatments report: the treatments performed in a period, optionally of one type or by
//! one doctor, each with its patient, its fee (treatment_fees.rs) and what was received for it.
//!
//! Payments are recorded for a patient, not for a treatment (payments.rs), so what was received
//! for each treatment is worked out: everything the patient has paid so far, less refunds, settles
//! their treatments from the oldest to the newest. Discounts given with payments then settle what
//! is left in the same order, and count as discounts of those treatments.
//!
//! Financial data: read from local-only tables, never sent anywhere.

use std::collections::HashSet;

use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};

use crate::invoices::round_money;
use crate::message::Message;
use crate::paging;
use crate::payments::KIND_REFUND;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// Which treatments to report (src/lib/treatments-report.ts).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    /// Performed in [from, to), unix milliseconds.
    pub from: i64,
    pub to: i64,
    /// treatment_types.id (hex); None for every type.
    pub treatment_type_id: Option<String>,
    /// Local user id (hex) of the doctor; None for everyone.
    pub performed_by: Option<String>,
    /// From 1; 0 means 1.
    pub page: u32,
    /// Rows per page (paging.rs).
    pub page_size: u32,
}

/// The money of one treatment, or of several together. All 0 for a treatment without a fee.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Amounts {
    /// Before the discount.
    pub fee: f64,
    /// The fee's own, and the share of those given with payments.
    pub discount: f64,
    /// What is owed: fee − discount.
    pub total: f64,
    pub received: f64,
    /// total − received.
    pub remaining: f64,
}

impl Amounts {
    fn new(fee: f64, discount: f64, received: f64) -> Self {
        let total = fee - discount;
        Self {
            fee: round_money(fee),
            discount: round_money(discount),
            total: round_money(total),
            received: round_money(received),
            remaining: round_money(total - received),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRow {
    pub treatment_id: String,
    pub patient_id: String,
    /// Empty while the patient has not been pulled yet (sync.rs).
    pub patient_name: String,
    pub performed_at: i64,
    /// Local user id (hex) of who performed it, if given.
    pub performed_by: Option<String>,
    pub procedure: String,
    pub tooth: String,
    /// As in patients::TreatmentRecord.
    pub treatment_type_id: Option<String>,
    pub treatment_type_name: Option<String>,
    pub amounts: Amounts,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TreatmentsReport {
    /// One page, newest first.
    pub rows: Vec<ReportRow>,
    pub page_size: i64,
    /// Over every page, like `patients` and `totals`.
    pub treatments: usize,
    pub patients: usize,
    pub totals: Amounts,
}

/// `settled_through` is what the patient must have paid for this treatment and every older one to be settled.
const ROWS_SQL: &str = "
    WITH owed AS (
        SELECT f.treatment_id, f.amount, f.discount, f.amount - f.discount AS total,
            sum(f.amount - f.discount) OVER (
                PARTITION BY t.patient_id ORDER BY t.performed_at, t.created_at, t.id ROWS UNBOUNDED PRECEDING
            ) AS settled_through
        FROM treatment_fees f JOIN treatments t ON t.id = f.treatment_id
        WHERE t.deleted_at IS NULL
    ), paid AS (
        SELECT patient_id, sum(CASE kind WHEN ?5 THEN -amount ELSE amount END) AS net, sum(discount) AS discounts
        FROM patient_payments GROUP BY patient_id
    )
    SELECT t.id, t.patient_id, coalesce(p.first_name || ' ' || p.last_name, ''), t.performed_at, t.performed_by,
        t.procedure, t.tooth, t.treatment_type_id, tt.name, coalesce(owed.amount, 0), coalesce(owed.discount, 0),
        coalesce(min(max(paid.net - (owed.settled_through - owed.total), 0), owed.total), 0),
        coalesce(min(max(paid.net + paid.discounts - (owed.settled_through - owed.total), 0), owed.total), 0)
    FROM treatments t
        LEFT JOIN patients p ON p.id = t.patient_id
        LEFT JOIN treatment_types tt ON tt.id = t.treatment_type_id
        LEFT JOIN owed ON owed.treatment_id = t.id
        LEFT JOIN paid ON paid.patient_id = t.patient_id
    WHERE t.deleted_at IS NULL AND t.performed_at >= ?1 AND t.performed_at < ?2
        AND (?3 IS NULL OR t.treatment_type_id = ?3)
        AND (?4 IS NULL OR t.performed_by = ?4)
    ORDER BY t.performed_at DESC, t.created_at DESC, t.id DESC";

fn from_row(row: &Row) -> rusqlite::Result<ReportRow> {
    // `settled`: by payments and the discounts given with them.
    let (received, settled): (f64, f64) = (row.get(11)?, row.get(12)?);
    Ok(ReportRow {
        treatment_id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        patient_id: hex::encode(row.get::<_, Vec<u8>>(1)?),
        patient_name: row.get(2)?,
        performed_at: row.get(3)?,
        performed_by: row.get::<_, Option<Vec<u8>>>(4)?.map(hex::encode),
        procedure: row.get(5)?,
        tooth: row.get(6)?,
        treatment_type_id: row.get::<_, Option<Vec<u8>>>(7)?.map(hex::encode),
        treatment_type_name: row.get(8)?,
        amounts: Amounts::new(row.get(9)?, row.get::<_, f64>(10)? + settled - received, received),
    })
}

fn parse_id(hex_id: Option<&str>, invalid: &str) -> Result<Option<Vec<u8>>, Message> {
    hex_id.map(hex::decode).transpose().map_err(|_| Message::new(invalid))
}

pub fn report(db: &Connection, filter: &Filter) -> Result<TreatmentsReport, Message> {
    let treatment_type = parse_id(filter.treatment_type_id.as_deref(), "treatments.errors.unknownType")?;
    let performed_by = parse_id(filter.performed_by.as_deref(), "treatments.errors.invalidPerformer")?;
    let rows: Vec<ReportRow> = db
        .prepare(ROWS_SQL)
        .and_then(|mut statement| {
            statement
                .query_map(params![filter.from, filter.to, treatment_type, performed_by, KIND_REFUND], from_row)?
                .collect()
        })
        .map_err(internal)?;

    let sum = |amount: fn(&Amounts) -> f64| rows.iter().map(|row| amount(&row.amounts)).sum::<f64>();
    let totals = Amounts::new(sum(|a| a.fee), sum(|a| a.discount), sum(|a| a.received));
    let treatments = rows.len();
    let patients = rows.iter().map(|row| &row.patient_id).collect::<HashSet<_>>().len();
    let (limit, offset) = paging::limits(filter.page, filter.page_size);
    let rows = rows.into_iter().skip(offset as usize).take(limit as usize).collect();
    Ok(TreatmentsReport { rows, page_size: limit, treatments, patients, totals })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;
    use crate::payments::KIND_PAYMENT;
    use crate::treatment_types::insert_for_test;

    const FILLING: [u8; 16] = [101; 16];
    const IMPLANT: [u8; 16] = [102; 16];

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-treatments-report-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[9u8; 32]).unwrap();
        insert_for_test(&db, FILLING, "Filling", true);
        insert_for_test(&db, IMPLANT, "Implant", true);
        db
    }

    /// A treatment by doctor 1, with a fee and discount unless `fee` is None.
    fn treatment(db: &Connection, id: u8, patient: u8, at: i64, kind: [u8; 16], fee: Option<(f64, f64)>) {
        db.execute(
            "INSERT INTO treatments (id, patient_id, performed_by, performed_at, procedure, treatment_type_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5, 1, 1)",
            params![[id; 16], [patient; 16], [1u8; 16], at, kind],
        )
        .unwrap();
        if let Some((amount, discount)) = fee {
            db.execute(
                "INSERT INTO treatment_fees (treatment_id, amount, discount, recorded_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 1, 1)",
                params![[id; 16], amount, discount, [1u8; 16]],
            )
            .unwrap();
        }
    }

    fn payment(db: &Connection, id: u8, patient: u8, kind: &str, amount: f64) {
        db.execute(
            "INSERT INTO patient_payments (id, patient_id, kind, amount, method, paid_at, recorded_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'cash', 1, ?5, 1, 1)",
            params![[id; 16], [patient; 16], kind, amount, [1u8; 16]],
        )
        .unwrap();
    }

    fn period(from: i64, to: i64) -> Filter {
        Filter { from, to, ..Filter::default() }
    }

    /// Each row's first id byte and what was received and remains.
    fn shown(report: &TreatmentsReport) -> Vec<(String, f64, f64)> {
        report.rows.iter().map(|r| (r.treatment_id[..2].to_owned(), r.amounts.received, r.amounts.remaining)).collect()
    }

    #[test]
    fn payments_settle_the_oldest_treatments_first() {
        let db = database("settle");
        treatment(&db, 1, 1, 10, FILLING, Some((1_000.0, 0.0)));
        treatment(&db, 2, 1, 20, IMPLANT, Some((600.0, 100.0)));
        treatment(&db, 3, 1, 30, FILLING, Some((400.0, 0.0)));
        treatment(&db, 4, 1, 40, FILLING, None);
        treatment(&db, 5, 2, 25, FILLING, Some((200.0, 0.0)));
        // Patient 1 paid 1,300 in all: the first is settled and 300 goes to the second. Patient 2 overpaid.
        payment(&db, 1, 1, KIND_PAYMENT, 1_400.0);
        payment(&db, 2, 1, KIND_REFUND, 100.0);
        payment(&db, 3, 2, KIND_PAYMENT, 250.0);

        let all = report(&db, &period(0, 100)).unwrap();
        let expected = [("04", 0.0, 0.0), ("03", 0.0, 400.0), ("05", 200.0, 0.0), ("02", 300.0, 200.0), ("01", 1_000.0, 0.0)];
        assert_eq!(shown(&all), expected.map(|(id, received, remaining)| (id.to_owned(), received, remaining)));
        assert_eq!((all.treatments, all.patients), (5, 2));
        assert_eq!(all.totals, Amounts { fee: 2_200.0, discount: 100.0, total: 2_100.0, received: 1_500.0, remaining: 600.0 });

        // Treatments outside the report still take their share of the payments.
        let later = report(&db, &period(20, 25)).unwrap();
        assert_eq!(shown(&later), [("02".to_owned(), 300.0, 200.0)]);

        // A deleted treatment is neither listed nor paid for.
        db.execute("UPDATE treatments SET deleted_at = 1 WHERE id = ?1", [[1u8; 16]]).unwrap();
        let settled = report(&db, &period(0, 21)).unwrap();
        assert_eq!(shown(&settled), [("02".to_owned(), 500.0, 0.0)]);
    }

    #[test]
    fn discounts_given_with_payments_settle_what_is_left() {
        let db = database("discounts");
        treatment(&db, 1, 1, 10, FILLING, Some((1_000.0, 0.0)));
        treatment(&db, 2, 1, 20, FILLING, Some((500.0, 50.0)));
        payment(&db, 1, 1, KIND_PAYMENT, 900.0);
        db.execute("UPDATE patient_payments SET discount = 300.0", []).unwrap();

        // 900 received for the first; its last 100, then 200 of the second, are discounted.
        let report = report(&db, &period(0, 100)).unwrap();
        let amounts: Vec<_> = report.rows.iter().map(|r| r.amounts).collect();
        assert_eq!(amounts, [
            Amounts { fee: 500.0, discount: 250.0, total: 250.0, received: 0.0, remaining: 250.0 },
            Amounts { fee: 1_000.0, discount: 100.0, total: 900.0, received: 900.0, remaining: 0.0 },
        ]);
        assert_eq!(report.totals.remaining, 250.0);
    }

    #[test]
    fn filters_by_type_and_doctor() {
        let db = database("filter");
        treatment(&db, 1, 1, 10, FILLING, Some((100.0, 0.0)));
        treatment(&db, 2, 2, 20, IMPLANT, Some((900.0, 0.0)));
        db.execute("UPDATE treatments SET performed_by = ?2 WHERE id = ?1", params![[2u8; 16], [7u8; 16]]).unwrap();
        let ids = |filter: Filter| shown(&report(&db, &filter).unwrap()).into_iter().map(|(id, ..)| id).collect::<Vec<_>>();

        assert_eq!(ids(Filter { treatment_type_id: Some(hex::encode(FILLING)), ..period(0, 100) }), ["01"]);
        assert_eq!(ids(Filter { performed_by: Some(hex::encode([7u8; 16])), ..period(0, 100) }), ["02"]);
        let invalid = Filter { treatment_type_id: Some("x".into()), ..period(0, 100) };
        assert_eq!(report(&db, &invalid).unwrap_err().key, "treatments.errors.unknownType");
    }

    #[test]
    fn totals_cover_every_page() {
        let db = database("pages");
        for id in 1..=6 {
            treatment(&db, id, 1, i64::from(id), FILLING, Some((10.0, 0.0)));
        }
        let second = report(&db, &Filter { page: 2, page_size: 5, ..period(0, 100) }).unwrap();
        assert_eq!(shown(&second), [("01".to_owned(), 0.0, 10.0)]);
        assert_eq!((second.treatments, second.totals.fee), (6, 60.0));
    }
}
