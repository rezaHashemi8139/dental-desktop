//! Two databases made the same, without a network between them.

use std::cell::{Cell as Count, RefCell};

use super::*;
use crate::auth::SessionInfo;
use crate::localdb::{self, ROLE_MANAGER};

const A: [u8; 16] = [1; 16];
const B: [u8; 16] = [2; 16];
const USER: [u8; 16] = [10; 16];

pub fn session(role: &str) -> SessionInfo {
    SessionInfo {
        user_id: hex::encode(USER),
        username: String::new(),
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

pub struct Side {
    pub db: Connection,
    pub cache: RefCell<Cache>,
    epoch: Count<u64>,
}

impl Database for Side {
    fn with<T>(&self, work: impl FnOnce(&Connection, u64) -> rusqlite::Result<T>) -> Result<T, Stop> {
        Ok(work(&self.db, self.epoch.get())?)
    }
}

impl Side {
    pub fn new(name: &str, peer: [u8; 16]) -> Self {
        let dir = std::env::temp_dir().join(format!("dental-lan-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[15u8; 32]).unwrap();
        let side = Self { db, cache: RefCell::default(), epoch: Count::new(1) };
        side.accept(peer);
        side
    }

    fn accept(&self, peer: [u8; 16]) {
        self.run(&format!(
            "INSERT INTO lan_shares (installation_id, computer_name, accepted, decided_by, decided_at)
             VALUES (x'{}', 'PC', 1, x'0a', 1)",
            hex::encode(peer)
        ));
    }

    fn run(&self, sql: &str) {
        self.db.execute_batch(sql).unwrap();
    }

    pub fn text(&self, sql: &str) -> String {
        self.db
            .query_row(sql, [], |row| row.get::<_, Cell>(0))
            .optional()
            .unwrap()
            .map_or("none".into(), |cell| match cell {
                Cell::Text(text) => text,
                Cell::Integer(number) => number.to_string(),
                Cell::Real(number) => number.to_string(),
                other => format!("{other:?}"),
            })
    }

    pub fn payment(&self, id: u8, amount: f64) {
        self.run(&format!(
            "INSERT INTO patient_payments (id, patient_id, kind, amount, method, paid_at, recorded_by, created_at, updated_at)
             VALUES (x'{id:032x}', x'05', 'payment', {amount:?}, 'cash', 5, x'0a', 1, 1)"
        ));
    }

    fn invoice(&self, items: &[(&str, f64)]) {
        self.run(
            "INSERT INTO invoices (id, number, supplier_id, issued_at, recorded_by, created_at, updated_at)
             VALUES (x'07', 1, x'08', 1, x'0a', 1, 1)",
        );
        self.items(items);
    }

    /// As invoices.rs does: every edit makes the items anew.
    fn items(&self, items: &[(&str, f64)]) {
        self.run("DELETE FROM invoice_items WHERE invoice_id = x'07'");
        for (position, (name, price)) in items.iter().enumerate() {
            self.run(&format!(
                "INSERT INTO invoice_items (id, invoice_id, position, name, quantity, unit_price)
                 VALUES (randomblob(16), x'07', {position}, '{name}', 1.0, {price:?})"
            ));
        }
    }
}

struct Pair {
    a: Side,
    b: Side,
    requests: Count<usize>,
}

impl Pair {
    fn new(name: &str) -> Self {
        Self { a: Side::new(&format!("{name}-a"), B), b: Side::new(&format!("{name}-b"), A), requests: Count::new(0) }
    }

    /// A round led by `a`. Every message goes through JSON, as on the network.
    fn sync(&self) -> usize {
        let call = |request: Request| {
            self.requests.set(self.requests.get() + 1);
            let sent = serde_json::to_vec(&request).unwrap();
            assert!(sent.len() < crate::lan_channel::MAX_FRAME);
            let request = serde_json::from_slice(&sent).unwrap();
            let reply = answer(&self.b.db, self.b.epoch.get(), &mut self.b.cache.borrow_mut(), &A, request)?;
            let answered = serde_json::to_vec(&reply).unwrap();
            assert!(answered.len() < crate::lan_channel::MAX_FRAME);
            Ok(serde_json::from_slice(&answered).unwrap())
        };
        lead(&self.a, &mut self.a.cache.borrow_mut(), &B, &call).unwrap()
    }

    fn both(&self, sql: &str) -> (String, String) {
        (self.a.text(sql), self.b.text(sql))
    }

    #[track_caller]
    fn same(&self, sql: &str, expected: &str) {
        assert_eq!(self.both(sql), (expected.to_owned(), expected.to_owned()));
    }

    fn conflicts(&self) -> (Vec<Conflict>, Vec<Conflict>) {
        (conflicts(&self.a.db, &B).unwrap(), conflicts(&self.b.db, &A).unwrap())
    }
}

const AMOUNT: &str = "SELECT amount FROM patient_payments WHERE id = x'00000000000000000000000000000001'";
const COUNT: &str = "SELECT count(*) FROM patient_payments";

/// Every table is either shared here or left out on purpose.
#[test]
fn every_table_is_decided() {
    const NOT_SHARED: &[&str] = &[
        "sync_cursors", "pending_members", "cities", "ai_conversations", "ai_messages", "ai_actions", "phone_keys",
        "lan_shares", "lan_base", "lan_conflicts", "lan_messages",
    ];
    let parts = SHARED.iter().filter_map(|shared| shared.parts).map(|(table, ..)| table);
    let mut decided: Vec<&str> = SHARED.iter().map(|shared| shared.name).chain(parts).chain(NOT_SHARED.iter().copied()).collect();
    let mut tables: Vec<&str> = localdb::SYNCED_TABLES.iter().chain(localdb::LOCAL_ONLY_TABLES).copied().collect();
    decided.sort();
    tables.sort();
    assert_eq!(decided, tables, "add each new table to SHARED or NOT_SHARED");
}

#[test]
fn records_go_both_ways_and_then_nothing_more() {
    let pair = Pair::new("both-ways");
    pair.a.payment(1, 1000.1);
    pair.b.payment(2, 2000.0);
    assert_eq!(pair.sync(), 1);
    pair.same(COUNT, "2");
    pair.same(AMOUNT, "1000.1");

    pair.requests.set(0);
    assert_eq!(pair.sync(), 0);
    assert_eq!(pair.requests.get(), 2, "only the digests and the end");
    assert_eq!(pair.conflicts(), (vec![], vec![]));
}

#[test]
fn changes_and_deletions_follow() {
    let pair = Pair::new("follow");
    for id in 1..=3 {
        pair.a.payment(id, 10.0);
    }
    pair.sync();
    pair.a.run("UPDATE patient_payments SET amount = 11.0, updated_at = 2 WHERE id = x'00000000000000000000000000000001'");
    pair.a.run("DELETE FROM patient_payments WHERE id = x'00000000000000000000000000000002'");
    pair.b.run("DELETE FROM patient_payments WHERE id = x'00000000000000000000000000000003'");
    pair.sync();
    pair.same(COUNT, "1");
    pair.same(AMOUNT, "11");
}

#[test]
fn different_fields_merge_and_the_same_field_waits_for_a_choice() {
    let pair = Pair::new("fields");
    pair.a.payment(1, 10.0);
    pair.sync();
    pair.a.run("UPDATE patient_payments SET amount = 20.0, notes = 'a'");
    pair.b.run("UPDATE patient_payments SET amount = 30.0, reference = 'b'");
    pair.sync();
    pair.same("SELECT notes || reference FROM patient_payments", "ab");
    assert_eq!(pair.both(AMOUNT), ("20".into(), "30".into()), "each keeps its own until someone chooses");
    let (at_a, at_b) = pair.conflicts();
    assert_eq!((at_a.len(), at_a[0].field.as_str()), (1, "amount"));
    assert_eq!((&at_a[0].mine, &at_a[0].theirs), (&at_b[0].theirs, &at_b[0].mine));

    // A later change of a field already merged is no conflict.
    pair.a.run("UPDATE patient_payments SET notes = 'later'");
    pair.sync();
    pair.same("SELECT notes FROM patient_payments", "later");
    assert_eq!(pair.conflicts().0.len(), 1);

    // Chosen on the computer that answers: its own value.
    pair.b.run("UPDATE lan_conflicts SET keep_mine = 1");
    pair.sync();
    pair.same(AMOUNT, "30");
    assert_eq!(pair.conflicts(), (vec![], vec![]));
}

#[test]
fn a_choice_does_not_count_for_a_later_value() {
    let pair = Pair::new("later-value");
    pair.a.payment(1, 10.0);
    pair.sync();
    pair.a.run("UPDATE patient_payments SET amount = 20.0");
    pair.b.run("UPDATE patient_payments SET amount = 30.0");
    pair.sync();
    pair.a.run("UPDATE lan_conflicts SET keep_mine = 1");
    pair.b.run("UPDATE patient_payments SET amount = 40.0");
    pair.sync();
    assert_eq!(pair.both(AMOUNT), ("20".into(), "40".into()));
    assert_eq!(pair.conflicts().0[0].keep_mine, None);
}

#[test]
fn deleted_here_and_changed_there_waits_for_a_choice() {
    for keep_deleted in [true, false] {
        let pair = Pair::new(&format!("deleted-{keep_deleted}"));
        pair.a.payment(1, 10.0);
        pair.sync();
        pair.a.run("DELETE FROM patient_payments");
        pair.b.run("UPDATE patient_payments SET amount = 30.0");
        pair.sync();
        assert_eq!(pair.both(COUNT), ("0".into(), "1".into()));
        assert_eq!(pair.conflicts().0[0].field, WHOLE_RECORD);
        pair.a.run(&format!("UPDATE lan_conflicts SET keep_mine = {}", i32::from(keep_deleted)));
        pair.sync();
        pair.same(COUNT, if keep_deleted { "0" } else { "1" });
        assert_eq!(pair.conflicts(), (vec![], vec![]));
    }
}

/// The one thing that must never happen: an emptied or restored database empties the other.
#[test]
fn clearing_or_restoring_one_side_deletes_nothing_on_the_other() {
    // Cleared, either side, and accepted again.
    for cleared_leads in [true, false] {
        let pair = Pair::new(&format!("cleared-{cleared_leads}"));
        (1..=3).for_each(|id| pair.a.payment(id, 10.0));
        pair.sync();
        let (side, peer) = if cleared_leads { (&pair.a, B) } else { (&pair.b, A) };
        localdb::clear_contents(&side.db).unwrap();
        side.accept(peer);
        side.epoch.set(2);
        pair.sync();
        pair.same(COUNT, "3");
    }
    // An older backup restored: it has an older mark, or the first one.
    for restored_leads in [true, false] {
        let pair = Pair::new(&format!("restored-{restored_leads}"));
        pair.a.payment(1, 10.0);
        pair.sync();
        let side = if restored_leads { &pair.a } else { &pair.b };
        let backup = std::env::temp_dir().join(format!("dental-lan-backup-{restored_leads}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&backup);
        localdb::export_copy(&side.db, &backup, &[16; 32]).unwrap();
        pair.a.payment(2, 20.0);
        pair.b.payment(3, 30.0);
        pair.sync();
        localdb::replace_contents(&side.db, &backup, &[16; 32]).unwrap();
        side.epoch.set(2);
        assert_eq!(side.text(COUNT), "1");
        pair.sync();
        pair.same(COUNT, "3");
        let _ = std::fs::remove_file(&backup);
    }
}

#[test]
fn an_invoice_and_its_items_are_one_record() {
    let pair = Pair::new("invoice");
    pair.a.invoice(&[("Gloves", 5.0)]);
    pair.sync();
    pair.same("SELECT count(*) || name FROM invoice_items", "1Gloves");
    // The same items under new ids are no change.
    pair.b.items(&[("Gloves", 5.0)]);
    assert_eq!(pair.sync(), 0);
    // Edited on both: never the items of both together.
    pair.a.items(&[("Gloves", 6.0)]);
    pair.b.items(&[("Gloves", 5.0), ("Masks", 3.0)]);
    pair.sync();
    assert_eq!(pair.both("SELECT count(*) FROM invoice_items"), ("1".into(), "2".into()));
    assert_eq!(pair.conflicts().0[0].field, "invoice_items");
    pair.a.run("UPDATE lan_conflicts SET keep_mine = 0");
    pair.sync();
    pair.same("SELECT sum(unit_price) FROM invoice_items", "8");
}

#[test]
fn an_invoice_paid_on_the_other_computer_is_not_deleted() {
    let pair = Pair::new("paid-invoice");
    pair.a.invoice(&[("Gloves", 5.0)]);
    pair.sync();
    pair.a.run("DELETE FROM invoice_items; DELETE FROM invoices;");
    pair.b.run(
        "INSERT INTO invoice_payments (id, invoice_id, amount, method, paid_at, recorded_by, created_at, updated_at)
         VALUES (x'09', x'07', 5.0, 'cash', 1, x'0a', 1, 1)",
    );
    pair.sync();
    assert_eq!(pair.b.text("SELECT count(*) FROM invoices"), "1");
    assert_eq!(pair.conflicts().0[0].field, WHOLE_RECORD);
}

fn patient(side: &Side, name: &str, phone: &str, updated_at: i64, state: &str) {
    side.run(&format!(
        "INSERT INTO patients (id, identity, first_name, last_name, phone, created_at, updated_at, sync_state)
         VALUES (x'05', '0012345679', '{name}', 'Ahmadi', '{phone}', {updated_at}, {updated_at}, '{state}');"
    ));
    crate::patients::number_new_files(&side.db).unwrap();
}

#[test]
fn patients_keep_waiting_for_the_server_and_get_a_file_number() {
    let pair = Pair::new("patients");
    patient(&pair.a, "Ali", "1", 5, SYNC_NEW);
    pair.sync();
    pair.same("SELECT first_name || sync_state || file_number FROM patients", "Alinew1001");

    pair.a.run("UPDATE patients SET sync_state = 'synced', phone = '2', updated_at = 9");
    pair.b.run("UPDATE patients SET sync_state = 'synced', address = 'x', updated_at = 7");
    pair.sync();
    pair.same("SELECT phone || address || sync_state || updated_at FROM patients", "2xchanged10");
}

/// Two computers that already had the same patient from the server: no questions, its rule applies.
#[test]
fn the_first_round_takes_the_latest_change_of_a_patient() {
    let pair = Pair::new("first-patients");
    patient(&pair.a, "Ali", "1", 5, "synced");
    patient(&pair.b, "Ali", "2", 6, SYNC_CHANGED);
    pair.sync();
    pair.same("SELECT phone || sync_state FROM patients", "2changed");
    assert_eq!(pair.conflicts(), (vec![], vec![]));
}

#[test]
fn a_colleagues_role_is_never_taken_over_silently() {
    let pair = Pair::new("roles");
    for (side, role) in [(&pair.a, ROLE_MANAGER), (&pair.b, "staff")] {
        side.run(&format!("INSERT INTO users (id, username, role, created_at) VALUES (x'0b', 'sara', '{role}', 1)"));
    }
    pair.sync();
    assert_eq!(pair.both("SELECT role FROM users"), (ROLE_MANAGER.into(), "staff".into()));
    assert_eq!(pair.conflicts().0[0].field, "role");
}

#[test]
fn many_records_go_in_pages() {
    let pair = Pair::new("pages");
    pair.b.run(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 9000)
         INSERT INTO expenses (id, title, amount, method, paid_at, notes, recorded_by, created_at, updated_at)
         SELECT randomblob(16), 'Expense ' || i, i * 1.1, 'cash', i, printf('%.*c', 200, 'x'), x'0a', 1, 1 FROM n",
    );
    assert_eq!(pair.sync(), 9000);
    let sum = pair.b.text("SELECT sum(amount) FROM (SELECT amount FROM expenses ORDER BY paid_at)");
    pair.same("SELECT sum(amount) FROM (SELECT amount FROM expenses ORDER BY paid_at)", &sum);
    assert_eq!(pair.sync(), 0);
}

#[test]
fn malformed_requests_are_refused() {
    let side = Side::new("malformed", A);
    let ask = |request| answer(&side.db, 1, &mut side.cache.borrow_mut(), &A, request);
    assert!(ask(Request::Manifest { table: "sqlite_master".into(), after: None }).is_err());
    assert!(ask(Request::Records { table: "phone_keys".into(), keys: vec![] }).is_err());
    let record = Record::from([("id".to_owned(), json!({ "b": "01" })), ("name); DROP TABLE users; --".to_owned(), json!("x"))]);
    let change = Change { key: "[{\"b\":\"01\"}]".into(), expected: None, record: Some(record) };
    assert_eq!(ask(Request::Apply { table: "expenses".into(), changes: vec![change] }).unwrap(), Reply::Applied { changed: 0 });
    side.text("SELECT count(*) FROM users");
}
