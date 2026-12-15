//! The clinic's financial summary for its owner: in a period, the money received from
//! patients and refunded to them (payments.rs), what the clinic paid (expenses.rs,
//! invoices.rs, colleague_payments.rs), the fees of the treatments performed (treatment_fees.rs), and how busy
//! it was: treatments, appointments and patients treated here for the first time. Each
//! figure is also split into the period's days or months, whose boundaries the frontend
//! sends, since only it knows the calendar in use.
//!
//! Financial data: read from local-only tables, never sent anywhere.

use rusqlite::{params, Connection, Row};
use serde::Serialize;

use crate::invoices::round_money;
use crate::message::Message;
use crate::payments::{KIND_PAYMENT, KIND_REFUND};

/// A year in days, the most buckets a period is split into.
const MAX_BUCKETS: usize = 366;
/// Procedures listed as the most performed.
const TOP_PROCEDURES: i64 = 6;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// The figures of a period, or of one of its days or months.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    /// Payments received from patients.
    pub received: f64,
    /// Money paid back to patients.
    pub refunded: f64,
    /// What the clinic paid: running costs and payments of suppliers' invoices.
    pub expenses: f64,
    /// Fees of the treatments performed, less their discounts, paid or not.
    pub billed: f64,
    pub treatments: i64,
    pub appointments: i64,
    /// Patients whose first treatment at the clinic falls in the period.
    pub new_patients: i64,
}

/// A treatment type (or, for treatments recorded before types existed, their procedure),
/// with how often it was performed and the fees set for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcedureTotal {
    pub procedure: String,
    pub count: i64,
    pub billed: f64,
}

/// What patients paid by one payment method (payments::METHODS).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MethodTotal {
    pub method: String,
    pub total: f64,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub totals: Totals,
    /// The same figures for the period before, to compare with.
    pub previous: Totals,
    /// One per day or month of the period, in order.
    pub buckets: Vec<Totals>,
    /// The most performed procedures of the period, the most frequent first.
    pub procedures: Vec<ProcedureTotal>,
    /// Payments received in the period by method, the largest first.
    pub methods: Vec<MethodTotal>,
    /// What patients owe the clinic now, over every period: each patient's fees less their net payments
    /// and the discounts given with them.
    pub receivable: f64,
}

/// Adds one row (its moment first) to the figures of the bucket it falls in.
type AddRow = fn(&mut Totals, &Row) -> rusqlite::Result<()>;

/// Each query lists the moments in [?1, ?2) that count towards a figure, first column first.
const FIGURES: &[(&str, AddRow)] = &[
    ("SELECT paid_at, amount, kind FROM patient_payments WHERE paid_at >= ?1 AND paid_at < ?2", |totals, row| {
        let amount: f64 = row.get(1)?;
        if row.get::<_, String>(2)? == KIND_REFUND {
            totals.refunded += amount;
        } else {
            totals.received += amount;
        }
        Ok(())
    }),
    (
        "SELECT paid_at, amount FROM expenses WHERE paid_at >= ?1 AND paid_at < ?2
         UNION ALL
         SELECT paid_at, amount FROM invoice_payments WHERE paid_at >= ?1 AND paid_at < ?2
         UNION ALL
         SELECT paid_at, amount FROM colleague_payments WHERE paid_at >= ?1 AND paid_at < ?2",
        |totals, row| {
            totals.expenses += row.get::<_, f64>(1)?;
            Ok(())
        },
    ),
    (
        "SELECT t.performed_at, f.amount - f.discount FROM treatment_fees f JOIN treatments t ON t.id = f.treatment_id
         WHERE t.deleted_at IS NULL AND t.performed_at >= ?1 AND t.performed_at < ?2",
        |totals, row| {
            totals.billed += row.get::<_, f64>(1)?;
            Ok(())
        },
    ),
    (
        "SELECT performed_at FROM treatments WHERE deleted_at IS NULL AND performed_at >= ?1 AND performed_at < ?2",
        |totals, _| {
            totals.treatments += 1;
            Ok(())
        },
    ),
    (
        "SELECT scheduled_at FROM appointments WHERE deleted_at IS NULL AND scheduled_at >= ?1 AND scheduled_at < ?2",
        |totals, _| {
            totals.appointments += 1;
            Ok(())
        },
    ),
    (
        "SELECT min(performed_at) AS first FROM treatments WHERE deleted_at IS NULL
         GROUP BY patient_id HAVING first >= ?1 AND first < ?2",
        |totals, _| {
            totals.new_patients += 1;
            Ok(())
        },
    ),
];

/// The bucket of `edges` (each bucket from one edge to the next) that `at` falls in.
fn bucket_of(edges: &[i64], at: i64) -> Option<usize> {
    let after = edges.partition_point(|&edge| edge <= at);
    (after > 0 && after < edges.len()).then(|| after - 1)
}

/// The figures of each bucket of `edges`.
fn bucket_totals(db: &Connection, edges: &[i64]) -> Result<Vec<Totals>, Message> {
    let mut buckets = vec![Totals::default(); edges.len() - 1];
    let range = params![edges[0], edges[edges.len() - 1]];
    for (sql, add) in FIGURES {
        let mut statement = db.prepare_cached(sql).map_err(internal)?;
        let mut rows = statement.query(range).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            if let Some(index) = bucket_of(edges, row.get(0).map_err(internal)?) {
                add(&mut buckets[index], row).map_err(internal)?;
            }
        }
    }
    for bucket in &mut buckets {
        round_totals(bucket);
    }
    Ok(buckets)
}

fn round_totals(totals: &mut Totals) {
    for amount in [&mut totals.received, &mut totals.refunded, &mut totals.expenses, &mut totals.billed] {
        *amount = round_money(*amount);
    }
}

fn sum(buckets: &[Totals]) -> Totals {
    let mut total = buckets.iter().fold(Totals::default(), |mut total, bucket| {
        total.received += bucket.received;
        total.refunded += bucket.refunded;
        total.expenses += bucket.expenses;
        total.billed += bucket.billed;
        total.treatments += bucket.treatments;
        total.appointments += bucket.appointments;
        total.new_patients += bucket.new_patients;
        total
    });
    round_totals(&mut total);
    total
}

/// The report of the period split at `edges` (unix milliseconds, increasing: each
/// bucket runs from one edge to the next), compared with [previous_from, edges[0]).
pub fn report(db: &Connection, edges: &[i64], previous_from: i64) -> Result<Report, Message> {
    let valid = (2..=MAX_BUCKETS + 1).contains(&edges.len())
        && edges.windows(2).all(|pair| pair[0] < pair[1])
        && previous_from < edges[0];
    if !valid {
        return Err(internal("invalid report period"));
    }
    let (from, to) = (edges[0], edges[edges.len() - 1]);
    let buckets = bucket_totals(db, edges)?;
    let previous = bucket_totals(db, &[previous_from, from])?.remove(0);

    let procedures = db
        .prepare(
            "SELECT coalesce(tt.name, trim(t.procedure)), count(*), coalesce(sum(f.amount - f.discount), 0)
             FROM treatments t LEFT JOIN treatment_fees f ON f.treatment_id = t.id
                LEFT JOIN treatment_types tt ON tt.id = t.treatment_type_id
             WHERE t.deleted_at IS NULL AND t.performed_at >= ?1 AND t.performed_at < ?2
             GROUP BY 1 ORDER BY 2 DESC, 3 DESC LIMIT ?3",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![from, to, TOP_PROCEDURES], |row| {
                    Ok(ProcedureTotal { procedure: row.get(0)?, count: row.get(1)?, billed: round_money(row.get(2)?) })
                })?
                .collect()
        })
        .map_err(internal)?;

    let methods = db
        .prepare(
            "SELECT method, sum(amount), count(*) FROM patient_payments
             WHERE kind = ?3 AND paid_at >= ?1 AND paid_at < ?2
             GROUP BY method ORDER BY 2 DESC",
        )
        .and_then(|mut statement| {
            statement
                .query_map(params![from, to, KIND_PAYMENT], |row| {
                    Ok(MethodTotal { method: row.get(0)?, total: round_money(row.get(1)?), count: row.get(2)? })
                })?
                .collect()
        })
        .map_err(internal)?;

    // A refund raises what the patient owes, as a payment lowers it.
    let receivable: f64 = db
        .query_row(
            "SELECT coalesce(sum(max(owed, 0)), 0) FROM (
                SELECT sum(amount) AS owed FROM (
                    SELECT t.patient_id, f.amount - f.discount AS amount FROM treatment_fees f JOIN treatments t ON t.id = f.treatment_id
                    WHERE t.deleted_at IS NULL
                    UNION ALL
                    SELECT patient_id, CASE kind WHEN ?1 THEN amount ELSE -amount - discount END FROM patient_payments
                ) GROUP BY patient_id
            )",
            [KIND_REFUND],
            |row| row.get(0),
        )
        .map_err(internal)?;

    Ok(Report { totals: sum(&buckets), previous, buckets, procedures, methods, receivable: round_money(receivable) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb;

    const DAY: i64 = 86_400_000;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-reports-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[9u8; 32]).unwrap()
    }

    fn treatment(db: &Connection, id: u8, patient: u8, at: i64, procedure: &str, fee: Option<f64>, deleted: bool) {
        db.execute(
            "INSERT INTO treatments (id, patient_id, performed_at, procedure, created_at, updated_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, 1, 1, ?5)",
            params![[id; 16], [patient; 16], at, procedure, deleted.then_some(at)],
        )
        .unwrap();
        if let Some(amount) = fee {
            db.execute(
                "INSERT INTO treatment_fees (treatment_id, amount, recorded_by, created_at, updated_at) VALUES (?1, ?2, ?3, 1, 1)",
                params![[id; 16], amount, [1u8; 16]],
            )
            .unwrap();
        }
    }

    fn payment(db: &Connection, id: u8, patient: u8, kind: &str, amount: f64, method: &str, at: i64) {
        db.execute(
            "INSERT INTO patient_payments (id, patient_id, kind, amount, method, paid_at, recorded_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, 1)",
            params![[id; 16], [patient; 16], kind, amount, method, at, [1u8; 16]],
        )
        .unwrap();
    }

    #[test]
    fn splits_the_period_and_compares_it_with_the_one_before() {
        let db = database("split");
        // Patient 1 came before the period, patient 2 for the first time on its second day.
        treatment(&db, 1, 1, -DAY, "Filling", Some(1_000.0), false);
        treatment(&db, 2, 1, 10, "Filling", Some(500.0), false);
        treatment(&db, 3, 2, DAY + 10, "Scaling", Some(300.0), false);
        treatment(&db, 4, 2, DAY + 20, "Filling", None, false);
        treatment(&db, 5, 2, DAY + 30, "Extraction", Some(9_000.0), true);
        // Scaling counts as 300: its fee less the discount.
        db.execute("UPDATE treatment_fees SET amount = 400.0, discount = 100.0 WHERE treatment_id = ?1", [[3u8; 16]]).unwrap();
        payment(&db, 1, 1, KIND_PAYMENT, 1_200.0, "cash", 20);
        payment(&db, 2, 2, KIND_PAYMENT, 100.0, "pos", DAY + 40);
        payment(&db, 3, 1, KIND_REFUND, 50.0, "cash", DAY + 50);
        payment(&db, 4, 1, KIND_PAYMENT, 400.0, "pos", -DAY);
        db.execute("UPDATE patient_payments SET discount = 30.0 WHERE id = ?1", [[2u8; 16]]).unwrap();
        db.execute(
            "INSERT INTO expenses (id, title, amount, method, paid_at, recorded_by, created_at, updated_at)
             VALUES (?1, 'Rent', 700.0, 'cash', ?2, ?3, 1, 1)",
            params![[1u8; 16], DAY + 60, [1u8; 16]],
        )
        .unwrap();
        db.execute(
            "INSERT INTO appointments (id, patient_id, scheduled_at, created_at, updated_at) VALUES (?1, ?2, 30, 1, 1)",
            params![[1u8; 16], [1u8; 16]],
        )
        .unwrap();

        let report = report(&db, &[0, DAY, 2 * DAY], -DAY).unwrap();

        let day = |b: &Totals| (b.received, b.refunded, b.expenses, b.billed, b.treatments, b.appointments, b.new_patients);
        assert_eq!(day(&report.buckets[0]), (1_200.0, 0.0, 0.0, 500.0, 1, 1, 0));
        assert_eq!(day(&report.buckets[1]), (100.0, 50.0, 700.0, 300.0, 2, 0, 1), "a deleted treatment counts for nothing");
        assert_eq!(day(&report.totals), (1_300.0, 50.0, 700.0, 800.0, 3, 1, 1));
        assert_eq!(day(&report.previous), (400.0, 0.0, 0.0, 1_000.0, 1, 0, 1));

        let procedures: Vec<_> = report.procedures.iter().map(|p| (p.procedure.as_str(), p.count, p.billed)).collect();
        assert_eq!(procedures, [("Filling", 2, 500.0), ("Scaling", 1, 300.0)]);
        let methods: Vec<_> = report.methods.iter().map(|m| (m.method.as_str(), m.total, m.count)).collect();
        assert_eq!(methods, [("cash", 1_200.0, 1), ("pos", 100.0, 1)], "refunds and earlier payments are left out");
        // Patient 1 owes 1,500 - (1,200 + 400 - 50) = -50: nothing. Patient 2 owes 300 - 100, less a discount of 30.
        assert_eq!(report.receivable, 170.0);
    }

    #[test]
    fn refuses_a_malformed_period() {
        let db = database("malformed");
        assert!(report(&db, &[0], -1).is_err());
        assert!(report(&db, &[0, 0], -1).is_err());
        assert!(report(&db, &[0, 1], 0).is_err());
        assert!(report(&db, &(0..=MAX_BUCKETS as i64 + 1).collect::<Vec<_>>(), -1).is_err());
    }
}
