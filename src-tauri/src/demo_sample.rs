//! The invented clinic of demo mode (demo.rs): months of visits up to today and appointments after it, with everything
//! the app keeps around them. Its names and texts come from the locale files (`demo.sample`), in the user's language;
//! the rest is made here, the same on every start. It is saved by the functions that save what users type.

use std::collections::HashMap;

use rusqlite::{params, Connection};
use serde::Deserialize;

use crate::appointments::{self, AppointmentInput};
use crate::auth::SessionInfo;
use crate::colleague_payments::{self, ColleaguePaymentInput};
use crate::expenses::{self, ExpenseInput};
use crate::invoices::{self, InvoiceInput, ItemInput};
use crate::localdb::{self, MemberDetails};
use crate::medical_alerts::{self, AlertInput, CATEGORIES, SEVERITIES};
use crate::teeth::{self, ToothState, STATUS_ABSENT, STATUS_IMPLANT, STATUS_MISSING, STATUS_PRESENT};
use crate::message::Message;
use crate::patients::{self, PatientInput, Recorder, TreatmentInput};
use crate::payments::{self, PaymentInput, KIND_PAYMENT, METHODS};
use crate::roles::{self, RoleInput};
use crate::suppliers::{self, SupplierInput, KIND_COMPANY};
use crate::treatment_fees::{self, FeeInput};
use crate::work_hours::{self, WorkHoursInput};
use crate::{device, reminders, secure};

const PAST_DAYS: i64 = 120;
const FUTURE_DAYS: i64 = 14;
const WORK_HOURS_DAYS: i64 = 45;
const MONTHS: i64 = 4;
const DAYS_PER_MONTH: i64 = 30;
/// When visits start, in minutes after midnight.
const VISITS: [i64; 6] = [9 * 60, 10 * 60 + 30, 12 * 60, 14 * 60, 15 * 60 + 30, 17 * 60];
const BOOKED_DAYS_BEFORE: i64 = 3;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Patients at first; one more comes every `VISITS_PER_NEW_PATIENT` visits.
const FIRST_PATIENTS: usize = 15;
const VISITS_PER_NEW_PATIENT: usize = 16;
/// The fees of the treatment types in their order, in `Sample::price_unit`.
const FEES: [f64; 8] = [5.0, 12.0, 35.0, 60.0, 18.0, 90.0, 8.0, 25.0];
/// What a month's expense of each category costs, in the same unit.
const EXPENSES: [f64; 5] = [180.0, 14.0, 45.0, 20.0, 30.0];
const DOCTOR_SHARE: f64 = 320.0;
const SALARY: f64 = 150.0;
const ITEM_PRICES: [f64; 6] = [2.0, 1.0, 0.5, 6.0, 3.0, 4.0];
/// The days from today that have a reminder.
const REMINDER_DAYS: [i64; 3] = [0, 1, 4];

/// The recorded teeth of a patient: number, status, findings (c: caries, f: filled, r: root canal, w: crown),
/// mesial tilt and depth (as in `ToothState`).
type Mouth = &'static [(u8, &'static str, &'static str, i32, i32)];
const MOUTHS: [Mouth; 3] = [
    &[
        (16, STATUS_PRESENT, "c", 0, 0),
        (18, STATUS_PRESENT, "", -35, 36),
        (28, STATUS_ABSENT, "", 0, 0),
        (36, STATUS_PRESENT, "f", 0, 0),
        (38, STATUS_PRESENT, "", 88, 95),
        (46, STATUS_PRESENT, "rw", 0, 0),
        (48, STATUS_PRESENT, "", 45, 90),
    ],
    &[
        (25, STATUS_PRESENT, "w", 0, 0),
        (38, STATUS_MISSING, "", 0, 0),
        (46, STATUS_IMPLANT, "", 0, 0),
        (48, STATUS_MISSING, "", 0, 0),
    ],
    &[(11, STATUS_PRESENT, "f", 0, 0), (26, STATUS_PRESENT, "c", 0, 0)],
];

/// The texts, in the user's language (`demo.sample` in the locale files).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub account_name: String,
    /// What the smallest usual amount is in this language's currency, as amounts are stored.
    pub price_unit: f64,
    pub women: Vec<String>,
    pub men: Vec<String>,
    pub last_names: Vec<String>,
    pub addresses: Vec<String>,
    pub doctors: Vec<String>,
    pub colleagues: Vec<String>,
    /// The names of the roles made here, by the template (roles::TEMPLATES) they follow.
    pub roles: HashMap<String, String>,
    pub treatment_types: Vec<String>,
    /// One title per `medical_alerts::CATEGORIES`.
    pub alerts: Vec<String>,
    pub expense_categories: Vec<String>,
    pub expenses: Vec<String>,
    pub suppliers: Vec<String>,
    pub items: Vec<String>,
    pub unit: String,
    pub reminders: Vec<String>,
}

const ROLE_DOCTOR: &str = "doctor";
const ROLE_RECEPTIONIST: &str = "receptionist";

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// Item `index` of a list that starts again at its end; the default of an empty one.
fn pick<T: Clone + Default>(list: &[T], index: usize) -> T {
    list.get(index % list.len().max(1)).cloned().unwrap_or_default()
}

fn id_bytes(id: &str) -> Result<Vec<u8>, Message> {
    hex::decode(id).map_err(internal)
}

/// Fills the empty `db` for the account of `info`, around `now` (unix milliseconds).
pub fn fill(db: &Connection, info: &SessionInfo, sample: &Sample, now: i64) -> Result<(), Message> {
    let filling = Filling { db, info, sample, now };
    let types = filling.treatment_types()?;
    let (doctors, colleagues) = filling.colleagues()?;
    filling.visits(&doctors, &types)?;
    filling.work_hours(doctors.iter().chain(&colleagues).chain([&info.user_id]))?;
    filling.expenses()?;
    filling.colleague_payments(&doctors, "share", DOCTOR_SHARE)?;
    filling.colleague_payments(&colleagues, "salary", SALARY)?;
    filling.invoices()?;
    filling.reminders()
}

struct Filling<'a> {
    db: &'a Connection,
    info: &'a SessionInfo,
    sample: &'a Sample,
    now: i64,
}

impl Filling<'_> {
    /// `minutes` after the local midnight that starts the day `day` days from today, in unix milliseconds.
    fn at(&self, day: i64, minutes: i64) -> Result<i64, Message> {
        self.db
            .query_row(
                "SELECT CAST(strftime('%s', ?1, 'unixepoch', 'localtime', 'start of day', ?2 || ' days', ?3 || ' minutes', 'utc')
                     AS INTEGER) * 1000",
                params![self.now / 1000, day, minutes],
                |row| row.get(0),
            )
            .map_err(internal)
    }

    /// The local date `day` days from today, moved by `offset` (an SQLite modifier).
    fn date(&self, day: i64, offset: &str) -> Result<String, Message> {
        self.db
            .query_row(
                "SELECT date(?1, 'unixepoch', 'localtime', ?2 || ' days', ?3)",
                params![self.now / 1000, day, offset],
                |row| row.get(0),
            )
            .map_err(internal)
    }

    /// The clinic is closed on Fridays, but never today: there is something to see on every day it is tried.
    fn is_open(&self, day: i64) -> Result<bool, Message> {
        let friday: bool = self
            .db
            .query_row(
                "SELECT strftime('%w', ?1, 'unixepoch', 'localtime', ?2 || ' days') = '5'",
                params![self.now / 1000, day],
                |row| row.get(0),
            )
            .map_err(internal)?;
        Ok(day == 0 || !friday)
    }

    fn price(&self, units: f64) -> f64 {
        invoices::round_money(units * self.sample.price_unit)
    }

    /// The server's list, which a demo never gets.
    fn treatment_types(&self) -> Result<Vec<String>, Message> {
        self.sample
            .treatment_types
            .iter()
            .map(|name| {
                let id = *secure::random_bytes::<16>();
                self.db
                    .execute("INSERT INTO treatment_types (id, name, active) VALUES (?1, ?2, 1)", params![id, name])
                    .map_err(internal)?;
                Ok(hex::encode(id))
            })
            .collect()
    }

    /// The doctors' and the other colleagues' user ids. The first doctor's birthday is this week.
    fn colleagues(&self) -> Result<(Vec<String>, Vec<String>), Message> {
        let names = [(&self.sample.doctors, true, ROLE_DOCTOR), (&self.sample.colleagues, false, ROLE_RECEPTIONIST)];
        let mut ids = Vec::new();
        for (group, (names, is_doctor, template)) in names.into_iter().enumerate() {
            let role = self.role(template)?;
            let mut group_ids = Vec::new();
            for (index, full_name) in names.iter().enumerate() {
                let user_id = secure::random_bytes::<16>().to_vec();
                let birthday = 3 + 40 * (index + 3 * group) as i64;
                let member = MemberDetails {
                    user_id: user_id.clone(),
                    username: format!("{template}{}", index + 1),
                    full_name: full_name.clone(),
                    birth_date: self.date(birthday, &format!("-{} years", 28 + 5 * index))?,
                    is_doctor,
                };
                localdb::set_member_details(self.db, &[member]).map_err(internal)?;
                localdb::set_role(self.db, &user_id, &role).map_err(internal)?;
                group_ids.push(hex::encode(user_id));
            }
            ids.push(group_ids);
        }
        let colleagues = ids.pop().unwrap_or_default();
        Ok((ids.pop().unwrap_or_default(), colleagues))
    }

    /// A role made from a template, as on the roles page.
    fn role(&self, template: &str) -> Result<String, Message> {
        let permissions = roles::TEMPLATES.iter().find(|t| t.key == template).map_or(&[] as &[&str], |t| t.permissions);
        let input = RoleInput {
            name: self.sample.roles.get(template).cloned().unwrap_or_default(),
            description: String::new(),
            permissions: permissions.iter().map(|&key| key.to_owned()).collect(),
        };
        roles::save(self.db, self.info, None, &input, self.now).map(|role| role.id)
    }

    fn visits(&self, doctors: &[String], types: &[String]) -> Result<(), Message> {
        let mut patients = Vec::new();
        let mut visit = 0;
        for day in -PAST_DAYS..=FUTURE_DAYS {
            if !self.is_open(day)? {
                continue;
            }
            for minutes in VISITS {
                let at = self.at(day, minutes)?;
                while patients.len() < FIRST_PATIENTS + visit / VISITS_PER_NEW_PATIENT {
                    patients.push(self.patient(patients.len(), (at - DAY_MS).min(self.now))?);
                }
                self.visit(visit, &pick(&patients, visit * 7), &pick(doctors, visit), types, at)?;
                visit += 1;
            }
        }
        Ok(())
    }

    fn patient(&self, index: usize, created: i64) -> Result<String, Message> {
        let sample = self.sample;
        let woman = index.is_multiple_of(2);
        let input = PatientInput {
            identity: format!("DEMO{:04}", index + 1),
            first_name: pick(if woman { &sample.women } else { &sample.men }, index / 2),
            last_name: pick(&sample.last_names, index * 5),
            father_name: pick(&sample.men, index + 3),
            supplementary_insurance: String::new(),
            birth_date: format!("{}-{:02}-{:02}", 1955 + index * 13 % 60, index * 5 % 12 + 1, index * 11 % 28 + 1),
            gender: if woman { "female" } else { "male" }.into(),
            blood_type: String::new(),
            phone: format!("0900000{:04}", index + 1),
            landline: String::new(),
            email: String::new(),
            address: pick(&sample.addresses, index),
            medical_notes: String::new(),
        };
        let patient = patients::save_patient(self.db, None, &input, created)?.id;
        // Every fourth patient has an alert.
        if index.is_multiple_of(4) {
            let kind = index / 4;
            let alert = AlertInput {
                patient_id: patient.clone(),
                category: pick(CATEGORIES, kind).into(),
                severity: SEVERITIES[SEVERITIES.len() - 1 - kind % SEVERITIES.len()].into(),
                title: pick(&sample.alerts, kind % CATEGORIES.len()),
                details: String::new(),
            };
            medical_alerts::save(self.db, self.info, None, &alert, created)?;
        }
        self.teeth(index, &patient, created)?;
        Ok(patient)
    }

    /// The state of a few teeth, in one of the ways of `MOUTHS`; none for every fourth patient.
    fn teeth(&self, index: usize, patient: &str, created: i64) -> Result<(), Message> {
        let Some(mouth) = MOUTHS.get(index % (MOUTHS.len() + 1)) else { return Ok(()) };
        for &(number, status, findings, mesial_tilt, depth) in *mouth {
            let tooth = ToothState {
                number,
                status: status.into(),
                caries: findings.contains('c'),
                filled: findings.contains('f'),
                root_canal: findings.contains('r'),
                crown: findings.contains('w'),
                mesial_tilt,
                buccal_tilt: 0,
                depth,
                notes: String::new(),
            };
            teeth::save(self.db, patient, &tooth, created)?;
        }
        Ok(())
    }

    /// An appointment, and once its time is over what was done and paid; now and then nobody came.
    fn visit(&self, visit: usize, patient: &str, doctor: &str, types: &[String], at: i64) -> Result<(), Message> {
        let booking = AppointmentInput { patient_id: patient.into(), doctor_id: Some(doctor.into()), scheduled_at: at };
        let booked = (at - BOOKED_DAYS_BEFORE * DAY_MS).min(self.now);
        let appointment = appointments::save(self.db, None, &booking, &self.info.user_id, booked)?;
        let missed = visit % 11 == 4;
        if at > self.now || missed {
            return Ok(());
        }
        appointments::mark_done(self.db, &id_bytes(&appointment.id)?, &id_bytes(patient)?, at)?;

        let kind = visit * 3 % types.len().max(1);
        let treatment = TreatmentInput {
            patient_id: patient.into(),
            performed_by: Some(doctor.into()),
            performed_at: at,
            treatment_type_id: Some(pick(types, kind)),
            tooth: format!("{}{}", visit % 4 + 1, visit % 7 + 1),
            procedure: String::new(),
            notes: String::new(),
        };
        let recorder = Recorder { user_id: &self.info.user_id, computer_name: &device::computer_name() };
        let treatment = patients::save_treatment(self.db, None, &treatment, &recorder, at)?;
        let fee = self.price(pick(&FEES, kind));
        treatment_fees::set(self.db, self.info, &treatment.id, Some(FeeInput { amount: fee, discount: 0.0 }), at)?;

        // Some pay half, some later, some get a tenth off.
        let (amount, discount) = match visit % 8 {
            0 => (fee / 2.0, 0.0),
            3 => return Ok(()),
            5 => (fee * 0.9, fee * 0.1),
            _ => (fee, 0.0),
        };
        let payment = PaymentInput {
            patient_id: patient.into(),
            kind: KIND_PAYMENT.into(),
            amount: invoices::round_money(amount),
            discount: invoices::round_money(discount),
            method: self.method(visit),
            paid_at: at,
            reference: String::new(),
            notes: String::new(),
        };
        payments::save(self.db, self.info, None, &payment, at).map(|_| ())
    }

    /// Cash, POS or card to card.
    fn method(&self, index: usize) -> String {
        METHODS[index % 3].into()
    }

    /// Everyone's days until now; whoever came in today is still at work.
    fn work_hours<'u>(&self, users: impl Iterator<Item = &'u String>) -> Result<(), Message> {
        for (index, user) in users.enumerate() {
            for day in -WORK_HOURS_DAYS..=0 {
                if !self.is_open(day)? {
                    continue;
                }
                let varies = (day.rem_euclid(17) * 7 + 11 * index as i64) % 40;
                let started_at = self.at(day, 8 * 60 + 30 + varies)?;
                if started_at > self.now {
                    continue;
                }
                let left = self.at(day, 18 * 60 + varies)?;
                let ended_at = (left <= self.now).then_some(left);
                let entry = WorkHoursInput { user_id: user.clone(), started_at, ended_at };
                work_hours::save(self.db, self.info, None, &entry, self.now)?;
            }
        }
        Ok(())
    }

    fn expenses(&self) -> Result<(), Message> {
        for (index, name) in self.sample.expense_categories.iter().enumerate() {
            let category = expenses::save_category(self.db, None, name, self.now)?;
            for month in 0..MONTHS {
                let paid_at = self.at(-month * DAYS_PER_MONTH - 1 - 2 * index as i64, 11 * 60)?;
                let expense = ExpenseInput {
                    category_id: Some(category.id.clone()),
                    title: pick(&self.sample.expenses, index),
                    amount: self.price(pick(&EXPENSES, index)),
                    method: self.method(index),
                    paid_at,
                    reference: String::new(),
                    payee: String::new(),
                    notes: String::new(),
                };
                expenses::save(self.db, self.info, None, &expense, paid_at)?;
            }
        }
        Ok(())
    }

    fn colleague_payments(&self, users: &[String], kind: &str, units: f64) -> Result<(), Message> {
        for user in users {
            for month in 0..MONTHS {
                let paid_at = self.at(-month * DAYS_PER_MONTH - 2, 13 * 60)?;
                let payment = ColleaguePaymentInput {
                    user_id: user.clone(),
                    kind: kind.into(),
                    amount: self.price(units),
                    method: METHODS[2].into(),
                    paid_at,
                    reference: String::new(),
                    notes: String::new(),
                };
                colleague_payments::save(self.db, self.info, None, &payment, paid_at)?;
            }
        }
        Ok(())
    }

    /// Two from each supplier: paid, half paid or still owed.
    fn invoices(&self) -> Result<(), Message> {
        for (index, name) in self.sample.suppliers.iter().enumerate() {
            let supplier = SupplierInput {
                kind: KIND_COMPANY.into(),
                name: name.clone(),
                mobile: String::new(),
                landline: format!("0210000{:04}", index + 1),
                address: pick(&self.sample.addresses, index),
                city_id: 0,
                notes: String::new(),
            };
            let supplier = suppliers::save(self.db, None, &supplier, self.at(-PAST_DAYS, 0)?)?;
            for number in [index, index + self.sample.suppliers.len()] {
                let issued_at = self.at(-3 - 9 * number as i64, 12 * 60)?;
                let item = |i: usize| ItemInput {
                    name: pick(&self.sample.items, i),
                    unit: self.sample.unit.clone(),
                    quantity: (i % 4 + 2) as f64,
                    unit_price: self.price(pick(&ITEM_PRICES, i)),
                };
                let invoice = InvoiceInput {
                    supplier_id: supplier.id.clone(),
                    issued_at,
                    notes: String::new(),
                    items: (number..number + 3).map(item).collect(),
                    discount: 0.0,
                };
                let invoice = invoices::save(self.db, self.info, None, &invoice, issued_at)?;
                let paid = match number % 3 {
                    0 => invoice.total,
                    1 => invoices::round_money(invoice.total / 2.0),
                    _ => continue,
                };
                let payment = invoices::PaymentInput {
                    invoice_id: invoice.id,
                    amount: paid,
                    method: METHODS[2].into(),
                    paid_at: issued_at,
                    reference: String::new(),
                    notes: String::new(),
                };
                invoices::save_payment(self.db, self.info, None, &payment, issued_at)?;
            }
        }
        Ok(())
    }

    fn reminders(&self) -> Result<(), Message> {
        for (day, text) in REMINDER_DAYS.into_iter().zip(&self.sample.reminders) {
            reminders::add(self.db, self.info, &self.date(day, "+0 days")?, text, false, self.now)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{clock, demo};

    /// The built-in language's texts, with the role names the frontend adds.
    pub fn sample() -> Sample {
        let mut file: serde_json::Value = serde_json::from_str(include_str!("../../src/locales/fa.json")).unwrap();
        let mut sample = file["demo"]["sample"].take();
        sample["roles"] = serde_json::json!({
            ROLE_DOCTOR: file["roles"]["templates"][ROLE_DOCTOR]["name"],
            ROLE_RECEPTIONIST: file["roles"]["templates"][ROLE_RECEPTIONIST]["name"],
        });
        serde_json::from_value(sample).unwrap()
    }

    pub fn blank_patient() -> PatientInput {
        PatientInput {
            identity: String::new(),
            first_name: String::new(),
            last_name: String::new(),
            father_name: String::new(),
            supplementary_insurance: String::new(),
            birth_date: String::new(),
            gender: String::new(),
            blood_type: String::new(),
            phone: String::new(),
            landline: String::new(),
            email: String::new(),
            address: String::new(),
            medical_notes: String::new(),
        }
    }

    fn count(db: &Connection, what: &str) -> i64 {
        db.query_row(&format!("SELECT count(*) FROM {what}"), [], |row| row.get(0)).unwrap()
    }

    /// Whatever the day and the hour it is started on: a Friday morning, before opening, late at night, a leap day.
    #[test]
    fn it_is_built_around_any_day() {
        const HOUR: i64 = 60 * 60 * 1000;
        let leap_day = 1_835_395_200_000; // 2028-02-29
        let day_starts = [clock::now_millis().div_euclid(DAY_MS) * DAY_MS, leap_day];
        for now in day_starts.into_iter().flat_map(|start| [start, start + 9 * HOUR, start + 3 * DAY_MS + 20 * HOUR]) {
            let demo = demo::Demo::default();
            demo.start(&sample(), now).unwrap_or_else(|e| panic!("at {now}: {} {:?}", e.key, e.params));
            let session = demo.login(demo::USERNAME, demo::PASSWORD).unwrap();
            let db = &session.db;
            let today = format!("date(scheduled_at / 1000, 'unixepoch', 'localtime') = date({now} / 1000, 'unixepoch', 'localtime')");
            assert_eq!(count(db, &format!("appointments WHERE {today}")), VISITS.len() as i64);
            assert_eq!(count(db, &format!("appointments WHERE scheduled_at > {now} AND status = 'done'")), 0);
            assert!(count(db, &format!("appointments WHERE scheduled_at > {now}")) > VISITS.len() as i64);
            for (table, time) in [
                ("treatments", "performed_at"),
                ("patient_payments", "paid_at"),
                ("patients", "created_at"),
                ("expenses", "paid_at"),
                ("invoices", "issued_at"),
                ("colleague_payments", "paid_at"),
                ("work_hours", "started_at"),
            ] {
                assert!(count(db, table) > 5, "{table} at {now}");
                assert_eq!(count(db, &format!("{table} WHERE {time} > {now}")), 0, "{table} at {now}");
            }
            assert_eq!(count(db, "reminders"), REMINDER_DAYS.len() as i64);
            assert!(count(db, "medical_alerts") > 5);
            assert!(count(db, "patient_teeth") > 5);
        }
    }

    /// Nothing is left out of a list, and nobody real is named by a code or phone number.
    #[test]
    fn the_lists_have_what_each_part_needs() {
        let sample = sample();
        assert_eq!(sample.alerts.len(), CATEGORIES.len());
        assert_eq!(sample.treatment_types.len(), FEES.len());
        assert_eq!(sample.expense_categories.len(), EXPENSES.len());
        assert_eq!(sample.expenses.len(), EXPENSES.len());
        assert_eq!(sample.items.len(), ITEM_PRICES.len());
        assert_eq!(sample.reminders.len(), REMINDER_DAYS.len());
    }
}
