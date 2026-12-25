//! What a patient owes: an optional fee for each treatment, less an optional
//! discount, listed as their debts with the treatment it is for. What they paid
//! is in payments.rs.
//!
//! Financial data: kept in the local database only (localdb::LOCAL_ONLY_TABLES),
//! never sent to the server, while the treatment itself syncs. A deleted
//! treatment's fee is no longer listed. Who may set a fee depends on their role
//! (roles.rs); only whoever set it, or a role allowed to manage all financial
//! records, can change or remove it (as with payments).

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::invoices::round_money;
use crate::message::Message;
use crate::payments::{self, MAX_AMOUNT};

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn parse_id(hex_id: &str) -> Result<[u8; 16], Message> {
    hex::decode(hex_id.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Message::new("treatments.errors.notFound"))
}

/// A treatment's fee as typed in the treatment dialog (src/lib/patients.ts).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeInput {
    /// Stored amount (src/i18n/currency.ts) before the discount, always positive.
    pub amount: f64,
    /// Taken off `amount`; 0 for none, never more than `amount`.
    #[serde(default)]
    pub discount: f64,
}

/// A treatment's fee, sent to the frontend with what it is for.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeRecord {
    pub treatment_id: String,
    /// Stored amount (src/i18n/currency.ts) before the discount, always positive.
    pub amount: f64,
    pub discount: f64,
    /// What is owed: amount − discount.
    pub total: f64,
    /// Local user id (hex) of who set it.
    pub recorded_by: String,
    /// The treatment's: unix milliseconds.
    pub performed_at: i64,
    pub procedure: String,
    pub tooth: String,
    /// As in patients::TreatmentRecord.
    pub treatment_type_id: Option<String>,
    pub treatment_type_name: Option<String>,
}

/// A patient's debts: the fees of their treatments, with their total.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeList {
    /// Newest treatment first.
    pub fees: Vec<FeeRecord>,
    /// The sum of the fees' totals, discounts taken off.
    pub total: f64,
}

fn from_row(row: &Row) -> rusqlite::Result<FeeRecord> {
    let (amount, discount): (f64, f64) = (row.get(1)?, row.get(8)?);
    Ok(FeeRecord {
        treatment_id: hex::encode(row.get::<_, Vec<u8>>(0)?),
        amount,
        discount,
        total: round_money(amount - discount),
        recorded_by: hex::encode(row.get::<_, Vec<u8>>(2)?),
        performed_at: row.get(3)?,
        procedure: row.get(4)?,
        tooth: row.get(5)?,
        treatment_type_id: row.get::<_, Option<Vec<u8>>>(6)?.map(hex::encode),
        treatment_type_name: row.get(7)?,
    })
}

/// Checks that `fee` (None: no fee) may become the fee of the treatment
/// `treatment_id` (None: a treatment not saved yet). Changing or removing a fee
/// is for whoever set it, or a role allowed to manage them all; giving the same one
/// again is not a change.
pub fn check(db: &Connection, session: &SessionInfo, treatment_id: Option<&str>, fee: Option<FeeInput>) -> Result<(), Message> {
    if let Some(FeeInput { amount, discount }) = fee {
        if !(amount.is_finite() && amount > 0.0 && amount <= MAX_AMOUNT) {
            return Err(Message::new("treatments.errors.invalidFee"));
        }
        if !(discount.is_finite() && (0.0..=amount).contains(&discount)) {
            return Err(Message::new("treatments.errors.invalidDiscount"));
        }
    }
    let Some(treatment_id) = treatment_id else {
        return Ok(());
    };
    let current: Option<(FeeInput, Vec<u8>)> = db
        .query_row(
            "SELECT amount, discount, recorded_by FROM treatment_fees WHERE treatment_id = ?1",
            [parse_id(treatment_id)?],
            |row| Ok((FeeInput { amount: row.get(0)?, discount: row.get(1)? }, row.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    match current {
        Some((current, recorded_by)) if Some(current) != fee => payments::check_change(session, &hex::encode(recorded_by)),
        _ => Ok(()),
    }
}

/// Sets the fee of a saved treatment, or removes it (None).
pub fn set(db: &Connection, session: &SessionInfo, treatment_id: &str, fee: Option<FeeInput>, now: i64) -> Result<(), Message> {
    check(db, session, Some(treatment_id), fee)?;
    let id = parse_id(treatment_id)?;
    let Some(FeeInput { amount, discount }) = fee else {
        db.execute("DELETE FROM treatment_fees WHERE treatment_id = ?1", [id]).map_err(internal)?;
        return Ok(());
    };
    let known: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM treatments WHERE id = ?1 AND deleted_at IS NULL)", [id], |row| row.get(0))
        .map_err(internal)?;
    if !known {
        return Err(Message::new("treatments.errors.notFound"));
    }
    let recorded_by = parse_id(&session.user_id).map_err(|_| internal("invalid session user id"))?;
    // A fee keeps whoever first set it.
    db.execute(
        "INSERT INTO treatment_fees (treatment_id, amount, discount, recorded_by, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (treatment_id) DO UPDATE
            SET amount = excluded.amount, discount = excluded.discount, updated_at = excluded.updated_at
         WHERE amount <> excluded.amount OR discount <> excluded.discount",
        params![id, amount, discount, recorded_by, now],
    )
    .map_err(internal)?;
    Ok(())
}

/// A patient's debts: the fees of their treatments not deleted, newest treatment first.
pub fn list(db: &Connection, patient_id: &str) -> Result<FeeList, Message> {
    let patient = hex::decode(patient_id.trim()).map_err(|_| Message::new("patients.errors.notFound"))?;
    let fees: Vec<FeeRecord> = db
        .prepare(
            "SELECT f.treatment_id, f.amount, f.recorded_by, t.performed_at, t.procedure, t.tooth, t.treatment_type_id, tt.name,
                f.discount
             FROM treatment_fees f JOIN treatments t ON t.id = f.treatment_id
                LEFT JOIN treatment_types tt ON tt.id = t.treatment_type_id
             WHERE t.patient_id = ?1 AND t.deleted_at IS NULL
             ORDER BY t.performed_at DESC",
        )
        .and_then(|mut statement| statement.query_map([patient], from_row)?.collect())
        .map_err(internal)?;
    let total = round_money(fees.iter().map(|fee| fee.total).sum());
    Ok(FeeList { fees, total })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};
    use crate::patients::{self, PatientInput, TreatmentInput};

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-fees-test-{name}-{}", std::process::id()));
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

    fn patient_input(code: &str) -> PatientInput {
        PatientInput {
            identity: code.into(),
            first_name: "Sara".into(),
            last_name: "Ahmadi".into(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        }
    }

    fn fee(amount: f64) -> Option<FeeInput> {
        Some(FeeInput { amount, discount: 0.0 })
    }

    fn treatment(db: &Connection, patient_id: &str, procedure: &str, performed_at: i64) -> String {
        let input = TreatmentInput {
            patient_id: patient_id.into(),
            treatment_type_id: Some(crate::treatment_types::test_type(db)),
            performed_by: Some(patients::TEST_RECORDER.user_id.into()),
            performed_at,
            tooth: "36".into(),
            procedure: procedure.into(),
            notes: String::new(),
        };
        patients::save_treatment(db, None, &input, &patients::TEST_RECORDER, 1).unwrap().id
    }

    #[test]
    fn lists_fees_with_their_treatments() {
        let db = database("list");
        let staff = session(1, ROLE_STAFF);
        let patient = patients::save_patient(&db, None, &patient_input("0012345679"), 1).unwrap().id;
        let filling = treatment(&db, &patient, "Filling", 100);
        let root_canal = treatment(&db, &patient, "Root canal", 200);
        treatment(&db, &patient, "Checkup", 300);

        set(&db, &staff, &filling, fee(1_500_000.0), 10).unwrap();
        set(&db, &staff, &root_canal, fee(4_000_000.0), 11).unwrap();
        let listed = list(&db, &patient).unwrap();
        let shown: Vec<(&str, f64)> = listed.fees.iter().map(|f| (f.procedure.as_str(), f.amount)).collect();
        assert_eq!(shown, [("Root canal", 4_000_000.0), ("Filling", 1_500_000.0)], "newest treatment first");
        assert_eq!(listed.total, 5_500_000.0);
        assert_eq!((listed.fees[0].tooth.as_str(), listed.fees[0].recorded_by.as_str()), ("36", staff.user_id.as_str()));

        // Changed, then removed.
        set(&db, &staff, &filling, fee(2_000_000.0), 12).unwrap();
        assert_eq!(list(&db, &patient).unwrap().total, 6_000_000.0);
        set(&db, &staff, &filling, None, 13).unwrap();
        assert_eq!(list(&db, &patient).unwrap().total, 4_000_000.0);

        // A deleted treatment is no longer owed for.
        patients::delete_treatment(&db, &root_canal, 14).unwrap();
        assert!(list(&db, &patient).unwrap().fees.is_empty());
        assert_eq!(set(&db, &staff, &root_canal, fee(1.0), 15).unwrap_err().key, "treatments.errors.notFound");
    }

    #[test]
    fn checks_the_amount() {
        let db = database("amount");
        let staff = session(1, ROLE_STAFF);
        let patient = patients::save_patient(&db, None, &patient_input("0012345679"), 1).unwrap().id;
        let filling = treatment(&db, &patient, "Filling", 100);
        for amount in [0.0, -5.0, f64::NAN, f64::INFINITY, 2e15] {
            assert_eq!(set(&db, &staff, &filling, fee(amount), 2).unwrap_err().key, "treatments.errors.invalidFee", "{amount}");
            assert_eq!(check(&db, &staff, None, fee(amount)).unwrap_err().key, "treatments.errors.invalidFee");
        }
        assert!(list(&db, &patient).unwrap().fees.is_empty());
    }

    #[test]
    fn a_discount_lowers_what_is_owed() {
        let db = database("discount");
        let (recorder, other) = (session(1, ROLE_STAFF), session(2, ROLE_STAFF));
        let patient = patients::save_patient(&db, None, &patient_input("0012345679"), 1).unwrap().id;
        let filling = treatment(&db, &patient, "Filling", 100);
        let discounted = |discount: f64| Some(FeeInput { amount: 1_000.0, discount });

        set(&db, &recorder, &filling, discounted(250.0), 2).unwrap();
        let listed = list(&db, &patient).unwrap();
        let shown = &listed.fees[0];
        assert_eq!((shown.amount, shown.discount, shown.total, listed.total), (1_000.0, 250.0, 750.0, 750.0));
        set(&db, &recorder, &filling, discounted(1_000.0), 3).unwrap();
        assert_eq!(list(&db, &patient).unwrap().total, 0.0, "a discount of the whole fee");

        for discount in [-1.0, 1_000.01, f64::NAN] {
            assert_eq!(check(&db, &recorder, None, discounted(discount)).unwrap_err().key, "treatments.errors.invalidDiscount");
        }
        // Changing only the discount is a change of the fee.
        assert_eq!(set(&db, &other, &filling, discounted(0.0), 4).unwrap_err().key, "payments.errors.notAllowed");
        set(&db, &other, &filling, discounted(1_000.0), 4).unwrap();
    }

    #[test]
    fn only_who_set_it_or_a_manager_changes_a_fee() {
        let db = database("access");
        let (recorder, other, manager) = (session(1, ROLE_STAFF), session(2, ROLE_STAFF), session(3, ROLE_MANAGER));
        let patient = patients::save_patient(&db, None, &patient_input("0012345679"), 1).unwrap().id;
        let filling = treatment(&db, &patient, "Filling", 100);
        set(&db, &recorder, &filling, fee(1000.0), 2).unwrap();

        // Saving the treatment again with the same fee is fine for anyone.
        set(&db, &other, &filling, fee(1000.0), 3).unwrap();
        assert_eq!(set(&db, &other, &filling, fee(2000.0), 4).unwrap_err().key, "payments.errors.notAllowed");
        assert_eq!(set(&db, &other, &filling, None, 4).unwrap_err().key, "payments.errors.notAllowed");
        // The manager's change keeps who set it.
        set(&db, &manager, &filling, fee(3000.0), 5).unwrap();
        let fee = &list(&db, &patient).unwrap().fees[0];
        assert_eq!((fee.amount, fee.recorded_by.as_str()), (3000.0, recorder.user_id.as_str()));
    }

    /// A corrected identification code gives the patient a new id; their debts follow with the treatments.
    #[test]
    fn fees_follow_a_corrected_identity() {
        let db = database("identity");
        let staff = session(1, ROLE_STAFF);
        let old_id = patients::save_patient(&db, None, &patient_input("0012345679"), 1).unwrap().id;
        let filling = treatment(&db, &old_id, "Filling", 100);
        set(&db, &staff, &filling, fee(1000.0), 2).unwrap();

        let new_id = patients::save_patient(&db, Some(&old_id), &patient_input("1234567891"), 3).unwrap().id;
        assert_eq!(list(&db, &new_id).unwrap().total, 1000.0);
        assert!(list(&db, &old_id).unwrap().fees.is_empty());
    }
}
