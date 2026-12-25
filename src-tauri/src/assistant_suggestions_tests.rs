//! What an empty conversation suggests (assistant_suggestions.rs), with the clinic of the assistant's own tests.

use super::*;
use crate::assistant_suggestions::{start, Suggested, Suggestion};

const HOUR_MS: i64 = 60 * 60_000;

fn book(db: &Connection, patient: &[u8; 16], doctor: Option<&[u8; 16]>, at: i64) -> String {
    let input = appointments::AppointmentInput { patient_id: hex::encode(patient), doctor_id: doctor.map(hex::encode), scheduled_at: at };
    // Booked before the time, which may be past now.
    appointments::save(db, None, &input, &hex::encode(BOSS), at - HOUR_MS).unwrap().id
}

/// Sara has an appointment today, Reza had one last week, Mina is only known from a conversation of the boss.
fn clinic(name: &str) -> Connection {
    let db = database(name);
    let sara = patient(&db, "0012345679", "سارا", "نمونه");
    let reza = patient(&db, "0012345687", "رضا", "آزمایشی");
    let mina = patient(&db, "0012345695", "مینا", "فرضی");
    book(&db, &sara, Some(&DOCTOR), now() + 2 * HOUR_MS);
    book(&db, &reza, Some(&DOCTOR), now() - 7 * 24 * HOUR_MS);
    let boss = hex::encode(BOSS);
    let conversation = history::create_conversation(&db, &boss, history::ORIGIN_DESKTOP, 1).unwrap();
    let card = CardRow { tool: "search_patients", outcome: "succeeded", patient_id: Some(mina), ..CardRow::default() };
    history::add_message(&db, &conversation, &boss, &NewMessage::User { text: "متن خصوصی", images: 0, voice_notes: 0 }, 2).unwrap();
    history::add_message(&db, &conversation, &boss, &NewMessage::Card(&card), 3).unwrap();
    db
}

fn begin(env: &Env, kept: &mut Option<Suggested>) -> crate::assistant_suggestions::Start {
    start(env, kept, localdb::ROLE_MANAGER, "fa", "Asia/Tehran").unwrap()
}

fn text_of(request: &Request) -> &str {
    let Request::StartTurn(start) = request else { panic!("no start") };
    &start.text
}

fn completed(request: &Request, text: &str) -> TurnReply {
    let ScriptedReply::Reply(answer) = reply(TurnStatus::Completed, 1, text, Vec::new()) else { panic!("no reply") };
    TurnReply { turn_id: request.turn_id().to_vec(), ..answer }
}

fn sentence(text: &str) -> Suggestion {
    Suggestion::Text { text: text.into() }
}

#[test]
fn the_facts_give_mixed_suggestions() {
    let db = clinic("suggest-items");
    let boss = hex::encode(BOSS);
    let doctor = || "دکتر نمونه".to_owned();
    assert_eq!(
        begin(&env(&db, &boss, now()), &mut None).items,
        [
            Suggestion::DoctorToday { doctor: doctor() },
            Suggestion::NextAppointment { patient: "سارا نمونه".into() },
            Suggestion::Book { patient: "مینا فرضی".into(), doctor: None },
            Suggestion::Book { patient: "رضا آزمایشی".into(), doctor: Some(doctor()) },
        ]
    );
    let wire = serde_json::to_value(Suggestion::DoctorToday { doctor: "x".into() }).unwrap();
    assert_eq!(wire, json!({ "kind": "doctorToday", "doctor": "x" }));
}

/// The disclosure: the app adds no patient's name, and no other conversation's text goes along.
#[test]
fn the_question_holds_no_name_and_no_text() {
    let db = clinic("suggest-question");
    let boss = hex::encode(BOSS);
    let question = begin(&env(&db, &boss, now()), &mut None).question.unwrap();
    let text = text_of(&question.request);
    assert!(text.is_ascii(), "{text}");
    assert!(text.contains("search_patients for patient p_") && text.contains("Doctor d_"), "{text}");
    let Request::StartTurn(start) = &question.request else { panic!("no start") };
    assert!(start.context.is_empty() && start.attachments.is_empty());
    let count = |table: &str| db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!((count("ai_conversations"), count("ai_messages")), (1, 2), "nothing is stored");
}

#[test]
fn each_role_gets_only_what_it_may_see() {
    let of = |name: &str, talked: bool, permissions: &[&str]| {
        let db = clinic(name);
        let user = colleague_with(&db, permissions.iter().map(|p| (*p).to_owned()).collect());
        if talked {
            let conversation = history::create_conversation(&db, &user, history::ORIGIN_PHONE, 1).unwrap();
            let own = Some(patient(&db, "0012345709", "نو", "بیمار"));
            let card = CardRow { tool: "search_patients", outcome: "succeeded", patient_id: own, ..CardRow::default() };
            history::add_message(&db, &conversation, &user, &NewMessage::Card(&card), 2).unwrap();
        }
        let started = begin(&env(&db, &user, now()), &mut None);
        (started.items, started.question.map(|question| text_of(&question.request).to_owned()))
    };
    let (items, question) =
        of("suggest-view", true, &[roles::PATIENTS_VIEW, roles::APPOINTMENTS_VIEW, roles::AI_USE, roles::AI_APPOINTMENTS_VIEW]);
    assert_eq!(items, [Suggestion::DoctorToday { doctor: "دکتر نمونه".into() }, Suggestion::Today], "no patient");
    assert!(!question.unwrap().contains("p_"));
    // The boss's conversation is not theirs, and nothing tells of the appointments they may not see.
    let search = [roles::PATIENTS_VIEW, roles::AI_USE, roles::AI_PATIENTS_SEARCH];
    let (items, question) = of("suggest-search", false, &search);
    assert!(items.is_empty() && question.is_none());
    let (items, question) = of("suggest-own", true, &search);
    let question = question.unwrap();
    assert!(items.is_empty() && question.contains("worked with lately") && !question.contains("ppointment"), "{question}");
}

#[test]
fn the_answer_becomes_sentences_with_names() {
    let db = clinic("suggest-answer");
    let boss = hex::encode(BOSS);
    let env = env(&db, &boss, now());
    let mut kept = None;
    let question = begin(&env, &mut kept).question.unwrap();
    let text = text_of(&question.request);
    let handle = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').find(|word| word.starts_with("p_")).unwrap().to_owned();
    let answer = format!("1. نوبت {handle} کی است؟\n- «نوبت‌های امروز»\n\nنوبت‌های امروز\nپرونده p_aaaaaaaaa1\n{}\n5 نوبت بعدی", "x".repeat(201));
    let answer = completed(&question.request, &answer);
    let sentences = question.finish(&mut kept, Some(&answer));
    assert_eq!(sentences, [sentence("نوبت مینا فرضی کی است؟"), sentence("نوبت‌های امروز"), sentence("5 نوبت بعدی")]);

    // The same facts are not paid for twice; others, another language or a later time are asked about again.
    let again = begin(&env, &mut kept);
    assert!(again.items == sentences && again.question.is_none());
    assert!(begin(&Env { now: now() + 31 * 60_000, ..env }, &mut kept).question.is_some());
    book(&db, &patient(&db, "0012345709", "نو", "بیمار"), None, now() + HOUR_MS);
    assert!(begin(&Env { now: now() + 32 * 60_000, ..env }, &mut kept).question.is_some());
}

#[test]
fn an_answer_of_another_kind_gives_nothing() {
    let db = clinic("suggest-refused");
    let boss = hex::encode(BOSS);
    let env = env(&db, &boss, now());
    let mut kept = None;
    let question = begin(&env, &mut kept).question.unwrap();
    let answer = completed(&question.request, "من در مورد این موضوعات اطلاعی ندارم.");
    assert!(question.finish(&mut kept, Some(&answer)).is_empty());
    let again = begin(&env, &mut kept);
    assert!(again.question.is_none() && again.items.len() == 4, "the facts themselves, without asking again");

    kept = None;
    let question = begin(&env, &mut kept).question.unwrap();
    let tools = TurnReply { status: TurnStatus::ToolCallsRequired, ..completed(&question.request, "a\nb") };
    assert!(question.finish(&mut kept, Some(&tools)).is_empty());

    // No answer: the next time asks again.
    kept = None;
    assert!(begin(&env, &mut kept).question.unwrap().finish(&mut kept, None).is_empty());
    assert!(begin(&env, &mut kept).question.is_some());
}
