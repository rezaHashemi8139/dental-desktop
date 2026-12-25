//! Payments through the assistant with a fake server: once only, taken back, and nothing told to the AI.

use super::*;
use crate::payments::{self, PaymentInput};

/// Rials of `toman`.
fn rials(toman: i64) -> f64 {
    (toman * 10) as f64
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn payments_saved(db: &Connection) -> i64 {
    count(db, "SELECT count(*) FROM patient_payments")
}

/// The history lines and log rows of recorded payments.
fn recorded_lines(db: &Connection) -> (i64, i64) {
    (
        count(db, "SELECT count(*) FROM ai_messages WHERE tool = 'record_payment' AND outcome = 'succeeded'"),
        count(db, "SELECT count(*) FROM ai_actions WHERE tool = 'record_payment' AND outcome = 'succeeded'"),
    )
}

/// A treatment of `patient` with a fee of `toman`, as `id`.
fn fee(db: &Connection, id: u8, patient: &[u8; 16], toman: i64, at: i64) {
    db.execute(
        "INSERT INTO treatments (id, patient_id, performed_at, procedure, created_at, updated_at, sync_state) VALUES (?1, ?2, ?3, 'x', ?3, ?3, 'synced')",
        params![[id; 16], patient, at],
    )
    .unwrap();
    db.execute(
        "INSERT INTO treatment_fees (treatment_id, amount, recorded_by, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![[id; 16], rials(toman), BOSS, at],
    )
    .unwrap();
}

/// A payment of `toman` recorded on the finance page.
fn paid(db: &Connection, patient: &[u8; 16], kind: &str, toman: i64, at: i64) {
    let input = PaymentInput {
        patient_id: hex::encode(patient),
        kind: kind.into(),
        amount: rials(toman),
        discount: 0.0,
        method: "cash".into(),
        paid_at: at,
        reference: String::new(),
        notes: String::new(),
    };
    payments::save(db, session_of(&hex::encode(DOCTOR)), None, &input, at).unwrap();
}

fn search_then_pay(arguments: serde_json::Value) -> Vec<ScriptedTurn> {
    let mut arguments = arguments;
    arguments["patient"] = json!("{{h0}}");
    vec![ScriptedTurn {
        replies: vec![
            calls(1, vec![call("c1", "search_patients", json!({ "name": "رضا احمدی" }))]),
            calls(2, vec![call("c2", "record_payment", arguments)]),
            says("انجام شد"),
        ],
    }]
}

fn two_million_cash() -> serde_json::Value {
    json!({ "amount": 2_000_000, "unit": "toman", "method": "cash" })
}

fn payment_card(conversation: &mut Conversation) -> PaymentCard {
    conversation
        .drain_events()
        .into_iter()
        .rev()
        .find_map(|e| match e {
            Event::Card { card: Card::Payment(card), .. } => Some(card),
            _ => None,
        })
        .expect("a payment card")
}

fn token_of(card: &PaymentCard) -> String {
    match card {
        PaymentCard::Confirm { token, .. } | PaymentCard::Recorded { undo_token: Some(token), .. } => token.clone(),
        card => panic!("no token on {card:?}"),
    }
}

/// A clinic with Reza Ahmadi, who owes 5,000,000 toman.
struct Clinic {
    db: Connection,
    reza: [u8; 16],
    boss: String,
}

fn clinic(name: &str) -> Clinic {
    let db = database(&format!("payment-{name}"));
    let reza = patient(&db, "0012345679", "رضا", "احمدی");
    fee(&db, 100, &reza, 5_000_000, now() - 1);
    Clinic { db, reza, boss: hex::encode(BOSS) }
}

/// Sends a message that asks for a payment with `arguments`, up to what the colleague sees then.
fn ask_to_pay<'a>(env: &Env<'a>, arguments: serde_json::Value) -> (Conversation, ScriptedServer, Step) {
    let server = ScriptedServer::new(search_then_pay(arguments));
    let mut conversation = Conversation::new(env).unwrap();
    let step = conversation.send(env, "رضا احمدی ۲ میلیون تومن نقد داد", true, "manager", "fa", "").unwrap();
    let step = drive(&mut conversation, env, &server, step);
    (conversation, server, step)
}

fn picked(method: &str) -> PaymentClick {
    PaymentClick { method: Some(method.into()), advance: false }
}

fn last_result(server: &ScriptedServer) -> ToolResult {
    submitted(server).pop().unwrap()
}

/// AC-201, AC-212, AC-216: nothing before the click, one payment after it and after a second one, and
/// the server learns no more than "recorded".
#[test]
fn a_payment_is_recorded_once_on_its_click() {
    let Clinic { db, reza, boss } = clinic("once");
    let env = env(&db, &boss, now());
    let (mut conversation, server, step) = ask_to_pay(&env, two_million_cash());
    assert_eq!(step, Step::Hold);
    let card = payment_card(&mut conversation);
    let PaymentCard::Confirm { patient, amount, method, debt, excess, repeated, changed, .. } = &card else { panic!("{card:?}") };
    assert_eq!((patient.last_name.as_str(), *amount, *method), ("احمدی", rials(2_000_000), Some("cash")));
    assert_eq!((*debt, *excess, repeated, *changed), (rials(5_000_000), 0.0, &None, false));
    assert_eq!(payments_saved(&db), 0, "nothing before the click");

    let token = token_of(&card);
    let step = conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
    assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
    assert!(conversation.pay(&env, &token, &PaymentClick::default()).is_err(), "a second click does nothing");
    let saved = payments::list(&db, &hex::encode(reza)).unwrap();
    assert_eq!(saved.payments.len(), 1);
    let payment = &saved.payments[0];
    assert_eq!((payment.amount, payment.method.as_str(), payment.paid_at), (20_000_000.0, "cash", env.now));
    assert_eq!((&payment.recorded_by, payment.discount), (&boss, 0.0));
    assert_eq!(recorded_lines(&db), (1, 1));
    let PaymentCard::Recorded { debt, undo_until, .. } = payment_card(&mut conversation) else { panic!("not recorded") };
    assert_eq!((debt, undo_until), (rials(3_000_000), Some(env.now + CONFIRMATION_TTL_MS)));

    let logged = history::list_actions(&db, 1, true, true).unwrap();
    assert_eq!((logged[0].tool.as_str(), logged[0].amount, logged[0].confirmed), ("record_payment", Some(rials(2_000_000)), true));
    assert_eq!(last_result(&server).result_json, r#"{"status":"recorded"}"#);
}

/// db-design test 9: the amount is in `ai_actions` alone, never in the history, and neither the payment nor
/// its log is part of a sync push.
#[test]
fn the_amount_stays_out_of_the_history_and_of_a_sync() {
    let Clinic { db, boss, .. } = clinic("stays");
    let env = env(&db, &boss, now());
    let history = || -> String {
        let mut rows = db.prepare("SELECT * FROM ai_messages").unwrap();
        let columns = rows.column_count();
        let lines = rows
            .query_map([], |row| (0..columns).map(|i| row.get::<_, rusqlite::types::Value>(i)).collect::<Result<Vec<_>, _>>())
            .unwrap();
        format!("{:?}", lines.map(Result::unwrap).collect::<Vec<_>>())
    };
    let pushed = || format!("{:?}", crate::sync::outbox(&db).unwrap().request);
    let before = pushed();
    assert!(before.contains("0012345679"), "the push is not empty: {before}");

    let (mut conversation, server, _) = ask_to_pay(&env, two_million_cash());
    let confirm = token_of(&payment_card(&mut conversation));
    let step = conversation.pay(&env, &confirm, &PaymentClick::default()).unwrap();
    drive(&mut conversation, &env, &server, step);
    assert_eq!(recorded_lines(&db), (1, 1));
    assert!(!history().contains("2000000"), "{}", history());
    assert_eq!(pushed(), before);

    let undo = token_of(&payment_card(&mut conversation));
    conversation.undo(&env, &undo).unwrap();
    assert_eq!(payments_saved(&db), 0);
    assert_eq!(count(&db, "SELECT count(*) FROM ai_actions WHERE amount IS NOT NULL"), 2, "the log keeps it");
    assert!(!history().contains("2000000"), "{}", history());
    assert_eq!(pushed(), before);
}

/// Every request to the server while the colleague confirms a card with `arguments`, and its results.
fn told(clinic: &Clinic, arguments: serde_json::Value, click: PaymentClick) -> (String, Vec<String>) {
    let env = env(&clinic.db, &clinic.boss, now());
    let (mut conversation, server, _) = ask_to_pay(&env, arguments);
    let token = token_of(&payment_card(&mut conversation));
    let step = conversation.pay(&env, &token, &click).unwrap();
    drive(&mut conversation, &env, &server, step);
    let results = submitted(&server).into_iter().skip(1).map(|r| format!("{:?} {} {}", r.status(), r.result_json, r.error_code)).collect();
    (format!("{:?}", server.requests()), results)
}

/// AC-216: no debt, remainder, warning, earlier payment or picked method reaches the server, and it cannot
/// tell a card with warnings from one without.
#[test]
fn the_server_learns_nothing_about_the_account() {
    let plain = clinic("told-plain");
    let warned = clinic("told-warned");
    fee(&warned.db, 101, &warned.reza, 7, now() - 1);
    paid(&warned.db, &warned.reza, payments::KIND_PAYMENT, 2_000_000, now() - 60_000);
    paid(&warned.db, &warned.reza, payments::KIND_PAYMENT, 3_333_333, now() - 60_000);
    let arguments = json!({ "amount": 2_000_000, "unit": "toman" });
    let (_, quiet) = told(&plain, arguments.clone(), picked("cheque"));
    let (sent, same) = told(&warned, arguments, PaymentClick { method: Some("cheque".into()), advance: true });
    assert_eq!(quiet, same);
    for private in ["cheque", "33333", "5000000", "50000000", "3000000", "repeat", "excess", "debt", "احمدی\", father"] {
        assert!(!sent.contains(private), "{private} reached the server");
    }
}

/// db-design test 2: the same call decided again, even with its token put back by force, answers from the
/// log. Also after the permission was taken away (test 4).
#[test]
fn a_call_that_was_recorded_never_records_again() {
    let Clinic { db, reza, .. } = clinic("forced");
    let user = front_desk(&db);
    let env = env(&db, &user, now());
    let (mut conversation, server, _) = ask_to_pay(&env, two_million_cash());
    let token = token_of(&payment_card(&mut conversation));
    let turn = conversation.turn.as_ref().unwrap();
    let (id, holding) = (turn.id, turn.holding.as_ref().unwrap());
    let actions = holding.actions.clone();
    conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
    store_role(&db, &[]);

    let turn = conversation.turn.as_mut().unwrap();
    assert_eq!(turn.id, id);
    turn.holding = Some(Holding { call_id: "c2".into(), tool: Tool::RecordPayment, actions, issued_at: env.now, since: env.now });
    let step = conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
    let Step::Send(Request::SubmitToolResults(sent)) = &step else { panic!("{step:?}") };
    assert_eq!(sent.results.last().unwrap().result_json, r#"{"status":"recorded"}"#);
    assert_eq!(payments::list(&db, &hex::encode(reza)).unwrap().payments.len(), 1);
    assert_eq!(recorded_lines(&db), (1, 1), "one line in the chat for one payment");
    let shown = conversation.drain_events().pop();
    let expired = Card::Failed { key: "assistant.errors.cardExpired".into() };
    assert!(matches!(&shown, Some(Event::Card { card, .. }) if *card == expired), "no amount or debt without the permission: {shown:?}");
    assert_eq!(count(&db, "SELECT count(*) FROM ai_actions"), 1);
    drop(server);
}

/// db-design test 3: a failure at the log row or at the history line leaves no payment, and the same
/// click works afterwards.
#[test]
fn a_failed_save_leaves_nothing_and_can_be_repeated() {
    for (table, name) in [("ai_actions", "log"), ("ai_messages", "history")] {
        let Clinic { db, boss, .. } = clinic(&format!("fails-{name}"));
        let env = env(&db, &boss, now());
        let (mut conversation, server, _) = ask_to_pay(&env, two_million_cash());
        let token = token_of(&payment_card(&mut conversation));
        db.execute_batch(&format!(
            "CREATE TEMP TRIGGER broken BEFORE INSERT ON main.{table} WHEN NEW.outcome = 'succeeded' BEGIN SELECT raise(ABORT, 'disk'); END;"
        ))
        .unwrap();
        assert!(conversation.pay(&env, &token, &PaymentClick::default()).is_err());
        assert_eq!((payments_saved(&db), recorded_lines(&db)), (0, (0, 0)), "{table}");
        assert!(conversation.drain_events().is_empty(), "never shown as recorded");
        db.execute_batch("DROP TRIGGER broken").unwrap();
        let step = conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
        assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
        assert_eq!((payments_saved(&db), recorded_lines(&db)), (1, (1, 1)), "{table}");
    }
}

/// AC-211, db-design test 5: a fee and a payment that cancel out still void the click.
#[test]
fn a_changed_account_shows_a_new_card() {
    let Clinic { db, reza, boss } = clinic("changed");
    let env = env(&db, &boss, now());
    let (mut conversation, server, _) = ask_to_pay(&env, two_million_cash());
    let first = token_of(&payment_card(&mut conversation));
    fee(&db, 101, &reza, 700_000, now());
    paid(&db, &reza, payments::KIND_PAYMENT, 700_000, now());
    assert_eq!(conversation.pay(&env, &first, &picked("pos")).unwrap(), Step::Hold);
    assert_eq!(recorded_lines(&db), (0, 0));
    let card = payment_card(&mut conversation);
    let PaymentCard::Confirm { changed, debt, method, .. } = &card else { panic!("{card:?}") };
    assert_eq!((*changed, *debt, *method), (true, rials(5_000_000), Some("pos")), "the picked method stays");
    assert!(conversation.pay(&env, &first, &PaymentClick::default()).is_err(), "the old card is void");
    let step = conversation.pay(&env, &token_of(&card), &PaymentClick::default()).unwrap();
    drive(&mut conversation, &env, &server, step);
    assert_eq!(recorded_lines(&db), (1, 1));
}

/// AC-207, AC-208, AC-209: no payment without a known method, nor above the debt without the tick.
#[test]
fn a_click_needs_a_method_and_the_advance_tick() {
    let Clinic { db, boss, .. } = clinic("method");
    let env = env(&db, &boss, now());
    let (mut conversation, _server, _) = ask_to_pay(&env, json!({ "amount": 20_000_000, "unit": "toman" }));
    let card = payment_card(&mut conversation);
    let PaymentCard::Confirm { method, excess, .. } = &card else { panic!("{card:?}") };
    assert_eq!((*method, *excess), (None, rials(15_000_000)));
    let token = token_of(&card);
    let mut refused = |click: PaymentClick| conversation.pay(&env, &token, &click).unwrap_err().key;
    assert_eq!(refused(picked("pos")), "closeout.errors.advanceRequired");
    assert_eq!(refused(PaymentClick { method: None, advance: true }), "assistant.payment.methodMissing");
    assert_eq!(refused(PaymentClick { method: Some("gold".into()), advance: true }), "payments.errors.invalidMethod");
    assert_eq!(payments_saved(&db), 0);
    conversation.pay(&env, &token, &PaymentClick { method: Some("pos".into()), advance: true }).unwrap();
    let method: String = db.query_row("SELECT method FROM patient_payments", [], |row| row.get(0)).unwrap();
    assert_eq!(method, "pos");
    // A click that names an amount or a patient is not even read (AC-227).
    assert!(serde_json::from_value::<PaymentClick>(json!({ "method": "pos", "advance": true, "amount": 1 })).is_err());
}

/// A credit is no room for more: the whole amount is an advance.
#[test]
fn a_credit_or_no_debt_makes_the_whole_amount_an_advance() {
    let Clinic { db, reza, boss } = clinic("credit");
    paid(&db, &reza, payments::KIND_PAYMENT, 6_000_000, now() - 3 * 86_400_000);
    let env = env(&db, &boss, now());
    let (mut conversation, _server, _) = ask_to_pay(&env, two_million_cash());
    let PaymentCard::Confirm { debt, excess, .. } = payment_card(&mut conversation) else { panic!("no card") };
    assert_eq!((debt, excess), (rials(-1_000_000), rials(2_000_000)));
}

/// AC-210, db-design test 6: only the same amount, received from the same patient, today.
#[test]
fn a_repeated_payment_is_named() {
    let day = (now() - 8 * 60 * 60_000, now() + 16 * 60 * 60_000);
    for (name, kind, toman, at, warned) in [
        ("morning", payments::KIND_PAYMENT, 2_000_000, day.0, true),
        ("evening", payments::KIND_PAYMENT, 2_000_000, day.1 - 1, true),
        ("yesterday", payments::KIND_PAYMENT, 2_000_000, day.0 - 1, false),
        ("tomorrow", payments::KIND_PAYMENT, 2_000_000, day.1, false),
        ("amount", payments::KIND_PAYMENT, 2_000_001, day.0, false),
        ("refund", payments::KIND_REFUND, 2_000_000, day.0, false),
        ("other", payments::KIND_PAYMENT, 2_000_000, day.0, false),
    ] {
        let Clinic { db, reza, boss } = clinic(&format!("repeat-{name}"));
        let other = patient(&db, "1234567891", "سارا", "نمونه");
        paid(&db, if name == "other" { &other } else { &reza }, kind, toman, at);
        let env = env(&db, &boss, now());
        let (mut conversation, _server, _) = ask_to_pay(&env, two_million_cash());
        let PaymentCard::Confirm { repeated, .. } = payment_card(&mut conversation) else { panic!("no card") };
        let expected = warned.then(|| payment::Repeated { at, recorded_by: "دکتر نمونه".into() });
        assert_eq!(repeated, expected, "{name}");
    }
}

/// FR-108: a permission taken away while the question is open: the pick shows no debt, only what is missing.
#[test]
fn a_picked_amount_needs_the_permission_again() {
    let Clinic { db, .. } = clinic("pick-denied");
    let user = front_desk(&db);
    let env = env(&db, &user, now());
    let (mut conversation, _server, _) = ask_to_pay(&env, json!({ "amount": 500, "unit": "toman", "method": "pos" }));
    let PaymentCard::Amount { options, .. } = payment_card(&mut conversation) else { panic!("no question") };
    // What needs it goes with it, or reading the role would bring it back.
    let without: Vec<String> = roles::all().into_iter().filter(|p| p != roles::FINANCE_RECORD && p != roles::FINANCE_MANAGE_ALL).collect();
    store_role(&db, &without);
    let step = conversation.decide(&env, &options[0].token, true, None).unwrap();
    assert!(matches!(step, Step::Send(_)), "the turn goes on: {step:?}");
    let shown = conversation.drain_events().pop();
    let denied = Card::Denied { permission: roles::FINANCE_RECORD.into() };
    assert!(matches!(&shown, Some(Event::Card { card, .. }) if *card == denied), "{shown:?}");
    assert_eq!(count(&db, "SELECT count(*) FROM ai_actions WHERE outcome = 'denied' AND amount IS NULL"), 1);
    assert_eq!(payments_saved(&db), 0);
}

/// AC-206 with the fake server: an unclear amount is asked on this computer, and the pick leads to the
/// confirmation card without a request; «هیچ‌کدام» leads to the form.
#[test]
fn an_unclear_amount_is_picked_from_full_amounts() {
    let Clinic { db, boss, .. } = clinic("unclear");
    let env = env(&db, &boss, now());
    let (mut conversation, server, step) = ask_to_pay(&env, json!({ "amount": 500, "unit": "toman", "method": "pos" }));
    assert_eq!(step, Step::Hold);
    let requests = server.requests().len();
    let PaymentCard::Amount { options, none_token, .. } = payment_card(&mut conversation) else { panic!("no question") };
    assert_eq!(options.iter().map(|o| (o.amount, o.unit)).collect::<Vec<_>>(), [(rials(500_000), Currency::Toman), (rials(500_000_000), Currency::Toman)]);
    assert_eq!(conversation.decide(&env, &options[0].token, true, None).unwrap(), Step::Hold);
    let PaymentCard::Confirm { amount, method, .. } = payment_card(&mut conversation) else { panic!("no card") };
    assert_eq!((amount, method, server.requests().len()), (rials(500_000), Some("pos"), requests));
    assert!(conversation.decide(&env, &none_token, true, None).is_err(), "the question is over");

    let (mut conversation, server, _) = ask_to_pay(&env, json!({ "amount": 2, "unit": "unstated" }));
    let PaymentCard::Amount { none_token, options, .. } = payment_card(&mut conversation) else { panic!("no question") };
    assert_eq!(options.len(), 1);
    let step = conversation.decide(&env, &none_token, true, None).unwrap();
    drive(&mut conversation, &env, &server, step);
    let card = payment_card(&mut conversation);
    assert!(matches!(card, PaymentCard::Form { reason: FormReason::Amount, amount: None, .. }), "{card:?}");
    assert_eq!((last_result(&server).status(), payments_saved(&db)), (ResultStatus::Cancelled, 0));
}

/// AC-206: a refused amount gets no card, and nothing is saved.
#[test]
fn a_refused_amount_gets_no_card() {
    let Clinic { db, boss, .. } = clinic("refused-amount");
    let env = env(&db, &boss, now());
    for (arguments, code) in [
        (json!({ "amount": 1_000_005, "unit": "rial" }), "amount_not_whole"),
        (json!({ "amount": 0, "unit": "toman" }), "invalid_arguments"),
        (json!({ "amount": 1e15 as i64, "unit": "toman" }), "invalid_arguments"),
        (json!({ "unit": "toman" }), "invalid_arguments"),
    ] {
        let (mut conversation, server, step) = ask_to_pay(&env, arguments);
        assert_eq!(step, Step::Finished);
        assert!(!conversation.drain_events().iter().any(|e| matches!(e, Event::Card { card: Card::Payment(_), .. })), "{code}");
        assert_eq!(last_result(&server).error_code, code);
    }
}

/// AC-236: a turn reads amounts in the currency it started with.
#[test]
fn a_turn_keeps_its_currency() {
    let Clinic { db, boss, .. } = clinic("currency");
    let env = Env { currency: Some(Currency::Rial), ..env(&db, &boss, now()) };
    let server = ScriptedServer::new(search_then_pay(json!({ "amount": 2_000_000, "unit": "unstated" })));
    let mut conversation = Conversation::new(&env).unwrap();
    let step = conversation.send(&env, "رضا احمدی ۲ میلیون داد", true, "manager", "fa", "").unwrap();
    let env = Env { currency: Some(Currency::Toman), ..env };
    drive(&mut conversation, &env, &server, step);
    let PaymentCard::Amount { options, .. } = payment_card(&mut conversation) else { panic!("no question") };
    assert_eq!(options.iter().map(|o| (o.amount, o.unit)).collect::<Vec<_>>(), [(20_000_000.0, Currency::Toman), (2_000_000.0, Currency::Rial)]);
}

/// AC-235: in another currency, and from the phone, the tool is sent as not possible here; a call of it
/// anyway saves nothing, and no card blames the role.
#[test]
fn a_tool_that_cannot_work_here_is_not_offered() {
    let Clinic { db, boss, .. } = clinic("unavailable");
    let dollars = Env { currency: None, ..env(&db, &boss, now()) };
    let phone = Env { origin: history::ORIGIN_PHONE, currency: None, ..env(&db, &boss, now()) };
    for (env, names) in [(dollars, &["record_payment"][..]), (phone, &["record_payment", "open_member_form"])] {
        let (mut conversation, server, step) = ask_to_pay(&env, two_million_cash());
        assert_eq!(step, Step::Finished);
        let Some(Request::StartTurn(start)) = server.requests().into_iter().next() else { panic!("no start") };
        assert_eq!(start.unavailable_tools, names);
        assert!(start.allowed_tools.iter().all(|tool| !names.contains(&tool.as_str())));
        assert!(!conversation.drain_events().iter().any(|e| matches!(e, Event::Card { .. })));
        assert_eq!((last_result(&server).error_code.as_str(), payments_saved(&db)), ("not_offered", 0));
    }
}

/// AC-235: a recording's request names the same tools as a typed message's, from everywhere.
#[test]
fn a_recording_names_the_same_tools_as_typed_text() {
    let Clinic { db, boss, .. } = clinic("voice-tools");
    let desktop = || env(&db, &boss, now());
    for (env, unavailable) in [
        (desktop(), &[][..]),
        (Env { currency: None, ..desktop() }, &["record_payment"]),
        (Env { origin: history::ORIGIN_PHONE, ..desktop() }, &["open_member_form"]),
    ] {
        let start = |request: Request| match request {
            Request::StartTurn(start) => (start.allowed_tools, start.unavailable_tools),
            _ => panic!("no start"),
        };
        let mut conversation = Conversation::new(&env).unwrap();
        let clip = Clip::new(AudioSource::Recorded, b"\x1a\x45\xdf\xa3 the sound".to_vec()).unwrap();
        let spoken = start(conversation.transcribe(&env, clip, "manager", "fa", "").unwrap());
        conversation.stop();
        let Step::Send(typed) = conversation.send(&env, "سلام", true, "manager", "fa", "").unwrap() else { panic!("no request") };
        assert_eq!(spoken, start(typed));
        assert_eq!(spoken.1, unavailable);
        assert!(spoken.0.iter().all(|tool| !unavailable.contains(&tool.as_str())));
    }
}

/// AC-218: a refund, a discount, another day and a photo only get the form's card, whatever is clear.
#[test]
fn some_payments_are_for_the_form_only() {
    let Clinic { db, boss, .. } = clinic("form-only");
    let env = env(&db, &boss, now());
    for (arguments, reason, amount) in [
        (json!({ "amount": 500_000, "unit": "toman", "formOnly": "refund" }), FormReason::Refund, Some(rials(500_000))),
        (json!({ "amount": 2_000_000, "unit": "toman", "formOnly": "otherDay" }), FormReason::OtherDay, Some(rials(2_000_000))),
        (json!({ "unit": "unstated", "formOnly": "discount" }), FormReason::Discount, None),
        (json!({ "amount": 2, "unit": "unstated", "formOnly": "discount" }), FormReason::Discount, None),
    ] {
        let (mut conversation, server, step) = ask_to_pay(&env, arguments);
        assert_eq!(step, Step::Finished);
        let PaymentCard::Form { reason: shown, amount: filled, method, .. } = payment_card(&mut conversation) else { panic!("no form") };
        assert_eq!((shown, filled, method), (reason, amount, None));
        assert_eq!(last_result(&server).result_json, r#"{"status":"shown"}"#);
    }

    let server = ScriptedServer::new(search_then_pay(two_million_cash()));
    let mut conversation = Conversation::new(&env).unwrap();
    let step = conversation.send(&env, "رضا احمدی", false, "manager", "fa", "").unwrap();
    conversation.turn.as_mut().unwrap().photo = true;
    assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
    assert!(matches!(payment_card(&mut conversation), PaymentCard::Form { reason: FormReason::Photo, .. }));
    // The confirmed words of an audio file are no photo.
    let server = ScriptedServer::new(search_then_pay(two_million_cash()));
    let step = conversation.send(&env, "رضا احمدی", false, "manager", "fa", "").unwrap();
    assert_eq!(drive(&mut conversation, &env, &server, step), Step::Hold);
    assert_eq!((payments_saved(&db), count(&db, "SELECT count(*) FROM ai_actions")), (0, 0));
}

/// FR-113: a photo sent as the window sends it, however clear the message is, gives the form's card and
/// no button that saves. The next message, without a photo, is an ordinary one.
#[test]
fn a_payment_from_a_real_photo_is_for_the_form_only() {
    let Clinic { db, boss, .. } = clinic("real-photo");
    let env = env(&db, &boss, now());
    let mut conversation = Conversation::new(&env).unwrap();
    let mut pay = |photos: Vec<Photo>| {
        let count = photos.len();
        conversation.photos = photos;
        let server = ScriptedServer::new(search_then_pay(two_million_cash()));
        let step = conversation.send(&env, "رضا احمدی ۲ میلیون تومن نقد داد", true, "manager", "fa", "").unwrap();
        let step = drive(&mut conversation, &env, &server, step);
        let Some(Request::StartTurn(start)) = server.requests().into_iter().next() else { panic!("no start") };
        assert_eq!(start.attachments.len(), count, "sent with the message");
        (step, payment_card(&mut conversation), conversation.turn.is_some(), last_result(&server).result_json)
    };
    for count in [1, photo::MAX_PHOTOS] {
        let photos = (0..count).map(|_| Photo::new(photo::tests::jpeg()).unwrap()).collect();
        let (step, card, waits, told) = pay(photos);
        assert_eq!((step, waits), (Step::Finished, false), "nothing waits for a click");
        assert!(matches!(card, PaymentCard::Form { reason: FormReason::Photo, amount: Some(amount), .. } if amount == rials(2_000_000)), "{card:?}");
        assert_eq!(told, r#"{"status":"shown"}"#);
    }
    let (step, card, ..) = pay(Vec::new());
    assert_eq!(step, Step::Hold);
    assert!(matches!(card, PaymentCard::Confirm { .. }), "{card:?}");
    assert_eq!((payments_saved(&db), recorded_lines(&db)), (0, (0, 0)));
}

/// AC-218: «تغییر در فرم» leaves the form's card, tells the server "shown", and logs nothing.
#[test]
fn a_card_can_be_turned_into_the_form() {
    let Clinic { db, boss, .. } = clinic("to-form");
    let env = env(&db, &boss, now());
    let (mut conversation, server, _) = ask_to_pay(&env, json!({ "amount": 2_000_000, "unit": "toman" }));
    let token = token_of(&payment_card(&mut conversation));
    assert_eq!(conversation.payment_form(&env, &token, Some("gold")).unwrap_err().key, "payments.errors.invalidMethod");
    let step = conversation.payment_form(&env, &token, Some("pos")).unwrap();
    assert_eq!(drive(&mut conversation, &env, &server, step), Step::Finished);
    let card = payment_card(&mut conversation);
    assert!(matches!(card, PaymentCard::Form { reason: FormReason::Edit, method: Some("pos"), amount: Some(20_000_000.0), .. }), "{card:?}");
    assert_eq!(last_result(&server).result_json, r#"{"status":"shown"}"#);
    assert!(conversation.pay(&env, &token, &PaymentClick::default()).is_err());
    assert_eq!((payments_saved(&db), count(&db, "SELECT count(*) FROM ai_actions")), (0, 0));
}

/// AC-202: «انصراف» leaves one row without an amount; an expired card nothing.
#[test]
fn a_cancelled_or_expired_card_saves_nothing() {
    let Clinic { db, boss, .. } = clinic("cancel");
    let start = env(&db, &boss, now());
    let (mut conversation, server, _) = ask_to_pay(&start, two_million_cash());
    let token = token_of(&payment_card(&mut conversation));
    let step = conversation.decide(&start, &token, false, None).unwrap();
    drive(&mut conversation, &start, &server, step);
    assert!(matches!(payment_card(&mut conversation), PaymentCard::Cancelled { amount: 20_000_000.0, .. }));
    assert_eq!(last_result(&server).status(), ResultStatus::Cancelled);
    let rows = count(&db, "SELECT count(*) FROM ai_actions WHERE tool = 'record_payment' AND outcome = 'cancelled' AND amount IS NULL AND payment_id IS NULL");
    assert_eq!((payments_saved(&db), rows), (0, 1));

    let (mut conversation, _server, _) = ask_to_pay(&start, two_million_cash());
    let token = token_of(&payment_card(&mut conversation));
    let late = env(&db, &boss, now() + CONFIRMATION_TTL_MS + 1);
    conversation.pay(&late, &token, &PaymentClick::default()).unwrap();
    assert_eq!((payments_saved(&db), count(&db, "SELECT count(*) FROM ai_actions")), (0, 1));
}

/// AC-214: a permission taken away while the card is open refuses the click, and the log says which.
#[test]
fn a_removed_permission_refuses_the_click() {
    let Clinic { db, .. } = clinic("denied");
    let user = front_desk(&db);
    let env = env(&db, &user, now());
    for missing in [roles::AI_PAYMENTS_RECORD, roles::FINANCE_RECORD] {
        store_role(&db, &roles::all());
        let (mut conversation, server, _) = ask_to_pay(&env, two_million_cash());
        let token = token_of(&payment_card(&mut conversation));
        // What needs it goes with it, or reading the role would bring it back.
        store_role(&db, &roles::all().into_iter().filter(|p| p != missing && p != roles::FINANCE_MANAGE_ALL).collect::<Vec<_>>());
        let step = conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
        drive(&mut conversation, &env, &server, step);
        assert!(conversation.drain_events().iter().any(|e| matches!(e, Event::Card { card: Card::Denied { permission }, .. } if permission == missing)));
        assert_eq!((payments_saved(&db), last_result(&server).status()), (0, ResultStatus::Denied));
        let row = history::list_actions(&db, 1, false, true).unwrap().remove(0);
        assert_eq!((row.outcome.as_str(), row.missing_permission.as_str(), row.amount), ("denied", missing, None));
        db.execute("DELETE FROM ai_actions", []).unwrap();
    }
}

/// AC-219: a payment is the message's one change.
#[test]
fn a_booking_after_a_payment_in_one_message_is_refused() {
    let Clinic { db, boss, .. } = clinic("one-change");
    let env = env(&db, &boss, now());
    let mut turns = search_then_pay(two_million_cash());
    turns[0].replies.insert(2, calls(3, vec![call("c3", "create_appointment", json!({ "patient": "{{h0}}", "date": { "relativeDays": 1 }, "time": "10:00" }))]));
    let server = ScriptedServer::new(turns);
    let mut conversation = Conversation::new(&env).unwrap();
    let step = conversation.send(&env, "رضا احمدی ۲ میلیون نقد داد و فردا ساعت ۱۰ نوبت", true, "manager", "fa", "").unwrap();
    drive(&mut conversation, &env, &server, step);
    let token = token_of(&payment_card(&mut conversation));
    let step = conversation.pay(&env, &token, &PaymentClick::default()).unwrap();
    drive(&mut conversation, &env, &server, step);
    assert_eq!((payments_saved(&db), appointments(&db)), (1, 0));
    assert!(submitted(&server).iter().any(|r| r.error_code == ONE_CHANGE));
}

/// A recorded payment, with its undo token.
fn recorded(env: &Env) -> (Conversation, String) {
    let (mut conversation, server, _) = ask_to_pay(env, two_million_cash());
    let token = token_of(&payment_card(&mut conversation));
    let step = conversation.pay(env, &token, &PaymentClick::default()).unwrap();
    drive(&mut conversation, env, &server, step);
    let undo = token_of(&payment_card(&mut conversation));
    (conversation, undo)
}

/// AC-213: taken back once, with both log rows and their amount; other payments stay.
#[test]
fn a_payment_is_taken_back_once() {
    let Clinic { db, reza, boss } = clinic("undo");
    let env = env(&db, &boss, now());
    let (mut conversation, undo) = recorded(&env);
    paid(&db, &reza, payments::KIND_PAYMENT, 100_000, now());
    let card = conversation.undo(&env, &undo).unwrap();
    assert!(matches!(&card, Card::Payment(PaymentCard::Undone { debt, .. }) if *debt == rials(4_900_000)), "{card:?}");
    assert!(conversation.undo(&env, &undo).is_err(), "once");
    assert_eq!(payments::list(&db, &hex::encode(reza)).unwrap().payments.len(), 1);
    let logged: Vec<_> = history::list_actions(&db, 1, true, true).unwrap().into_iter().map(|row| (row.tool, row.amount)).collect();
    assert_eq!(logged.len(), 2);
    for tool in ["record_payment", history::UNDO_PAYMENT] {
        assert!(logged.contains(&(tool.to_owned(), Some(rials(2_000_000)))), "{tool}");
    }
    let same: bool = db.query_row("SELECT count(DISTINCT payment_id) = 1 FROM ai_actions", [], |row| row.get(0)).unwrap();
    assert!(same, "both rows name the payment");
    assert_eq!(count(&db, "SELECT count(*) FROM ai_messages WHERE tool = 'undo_payment' AND outcome = 'succeeded'"), 1);
}

/// AC-213, db-design test 7: nothing is removed after 5 minutes, after any edit, or without permission.
#[test]
fn a_changed_payment_is_not_taken_back() {
    let edits = [
        ("amount", "amount = amount + 10"),
        ("method", "method = 'pos'"),
        ("day", "paid_at = paid_at - 1"),
        ("notes", "notes = 'x'"),
        ("reference", "reference = '7'"),
        ("kind", "kind = 'refund'"),
        ("discount", "discount = 10"),
        ("saved", "updated_at = updated_at + 1"),
        ("patient", "patient_id = x'01010101010101010101010101010101'"),
    ];
    for (name, edit) in edits {
        let Clinic { db, boss, .. } = clinic(&format!("undo-{name}"));
        let env = env(&db, &boss, now());
        let (mut conversation, undo) = recorded(&env);
        db.execute(&format!("UPDATE patient_payments SET {edit}"), []).unwrap();
        assert_eq!(conversation.undo(&env, &undo).unwrap(), Card::Failed { key: "assistant.payment.undoChanged".into() }, "{name}");
        assert_eq!((payments_saved(&db), count(&db, "SELECT count(*) FROM ai_actions")), (1, 1), "{name}");
    }

    let Clinic { db, boss, .. } = clinic("undo-late");
    let start = env(&db, &boss, now());
    let (mut conversation, undo) = recorded(&start);
    let late = env(&db, &boss, now() + CONFIRMATION_TTL_MS + 1);
    assert_eq!(conversation.undo(&late, &undo).unwrap_err().key, "assistant.payment.undoOver");
    db.execute("DELETE FROM patient_payments", []).unwrap();
    assert_eq!(conversation.undo(&start, &undo).unwrap(), Card::Failed { key: "assistant.payment.undoChanged".into() }, "already deleted");

    let Clinic { db, .. } = clinic("undo-denied");
    let user = front_desk(&db);
    let env = env(&db, &user, now());
    let (mut conversation, undo) = recorded(&env);
    store_role(&db, &[roles::AI_USE.to_owned()]);
    assert_eq!(conversation.undo(&env, &undo).unwrap(), Card::Denied { permission: roles::FINANCE_RECORD.into() });
    assert_eq!(payments_saved(&db), 1);
    let row = count(&db, "SELECT count(*) FROM ai_actions WHERE tool = 'undo_payment' AND outcome = 'denied' AND amount IS NULL");
    assert_eq!(row, 1);
}

/// A write that fails leaves the payment and its button as they were.
#[test]
fn a_failed_undo_can_be_repeated() {
    let Clinic { db, boss, .. } = clinic("undo-fails");
    let env = env(&db, &boss, now());
    let (mut conversation, undo) = recorded(&env);
    db.execute_batch("CREATE TEMP TRIGGER broken BEFORE INSERT ON main.ai_actions BEGIN SELECT raise(ABORT, 'disk'); END;").unwrap();
    assert!(conversation.undo(&env, &undo).is_err());
    assert_eq!(payments_saved(&db), 1);
    db.execute_batch("DROP TRIGGER broken").unwrap();
    conversation.undo(&env, &undo).unwrap();
    assert_eq!(payments_saved(&db), 0);
}

/// db-design test 7: after a corrected identity code the payment is another patient's: it stays, and the
/// log still has its patient.
#[test]
fn an_identity_correction_ends_the_undo() {
    let Clinic { db, reza, boss } = clinic("undo-identity");
    let env = env(&db, &boss, now());
    let (mut conversation, undo) = recorded(&env);
    let of_patient = |id: &[u8]| -> i64 { db.query_row("SELECT count(*) FROM ai_messages WHERE patient_id = ?1", [id], |row| row.get(0)).unwrap() };
    let touched = || count(&db, "SELECT updated_at FROM ai_conversations");
    let (cards, before) = (of_patient(&reza), touched());
    assert!(cards > 0);
    let input = PatientInput {
        identity: "1234567891".into(),
        first_name: "رضا".into(),
        last_name: "احمدی".into(),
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
    };
    let corrected = patients::save_patient(&db, Some(&hex::encode(reza)), &input, now() + 60_000).unwrap();
    assert_eq!((of_patient(&reza), of_patient(&hex::decode(&corrected.id).unwrap())), (0, cards), "the history lines go with the patient");
    assert_eq!(touched(), before, "the list of conversations keeps its order");
    assert_eq!(conversation.undo(&env, &undo).unwrap(), Card::Failed { key: "assistant.payment.undoChanged".into() });
    assert_eq!(payments_saved(&db), 1);
    assert_eq!(history::list_actions(&db, 1, true, true).unwrap()[0].patient_name.as_deref(), Some("رضا احمدی"));
}

/// AC-202, AC-213: a lock drops a waiting card and the undo with the conversation. When the phone takes the
/// conversation over, only the undo goes.
#[test]
fn a_payments_buttons_end_with_the_conversation() {
    let Clinic { db, boss, .. } = clinic("void");
    let env = env(&db, &boss, now());
    let (conversation, _undo) = recorded(&env);
    let id = conversation.stored_id;
    let mut live = Live::default();
    live.of(&boss, 1).insert(id, conversation);
    live.void_buttons(&db, &id, &boss, env.now).unwrap();
    assert!(live.of(&boss, 1)[&id].undo_payments.is_empty());
    live.clear();
    assert!(live.of(&boss, 1).is_empty());
}

/// AC-220, AC-222: the form's card holds what the colleague wrote; without the permission there is none.
#[test]
fn a_new_colleague_only_opens_the_form() {
    let Clinic { db, .. } = clinic("member");
    let user = front_desk(&db);
    let env = env(&db, &user, now());
    let users = count(&db, "SELECT count(*) FROM users");
    let open = json!({ "doctor": true, "fullName": "دکتر علی رضایی", "medicalCode": "12345", "mobile": "09121112233" });
    let ask = || {
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![calls(1, vec![call("c1", "open_member_form", open.clone())]), says("باز شد")] }]);
        let mut conversation = Conversation::new(&env).unwrap();
        let step = conversation.send(&env, "دکتر علی رضایی رو اضافه کن، نظام پزشکی ۱۲۳۴۵", true, "front", "fa", "").unwrap();
        drive(&mut conversation, &env, &server, step);
        let card = conversation.drain_events().into_iter().find_map(|e| match e {
            Event::Card { card, .. } => Some(card),
            _ => None,
        });
        (card.expect("a card"), last_result(&server))
    };
    let (card, result) = ask();
    assert_eq!(card, Card::MemberForm { doctor: true, full_name: "علی رضایی".into(), mobile: String::new(), medical_code: "12345".into() });
    assert_eq!(result.result_json, r#"{"status":"shown"}"#);
    for missing in [roles::AI_EMPLOYEES_ADD, roles::EMPLOYEES_ADD] {
        store_role(&db, &roles::all().into_iter().filter(|p| p != missing).collect::<Vec<_>>());
        assert_eq!(ask().0, Card::Denied { permission: missing.into() });
    }
    assert_eq!(count(&db, "SELECT count(*) FROM users"), users);
}
