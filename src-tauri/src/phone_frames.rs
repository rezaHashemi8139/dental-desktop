//! Every frame this computer can send opens on the phone, with nothing changed: the phone app's own types
//! (`phone_protocol::to_phone`) read what the desktop's types write. A frame the phone cannot read ends
//! its link.

use std::collections::HashSet;

use phone_protocol::files::OfferedFile;
use phone_protocol::to_phone as phone;
use serde_json::{json, Value};

use crate::assistant::Event;
use crate::assistant_history::StoredMessage;
use crate::assistant_payment::{AmountOption, Currency, FormReason, PaymentCard, Repeated};
use crate::assistant_run::{Action, AppointmentView, Asks, Card, ChooserRow, ClashView, PatientView, SlotView};
use crate::assistant_suggestions::Suggestion;
use crate::medical_alerts::AlertRecord;
use crate::message::Message;
use crate::phone_cards::for_phone;
use crate::phone_channel::{Conversation, ConversationState, Numbered, PhoneEvent, SpeechModel, Status, ToPhone};
use crate::phone_history::{Listed, Part};
use crate::speech_model::Offer;

fn patient(filled: bool) -> PatientView {
    PatientView {
        id: "0a".into(),
        first_name: "سارا".into(),
        last_name: "نمونه".into(),
        father_name: String::new(),
        file_number: filled.then_some(12),
        birth_date: String::new(),
        masked_phone: "1234".into(),
        next_appointment: filled.then_some(1_800_000_000_000),
    }
}

fn slot(filled: bool) -> SlotView {
    SlotView { at: 1_800_000_000_000, doctor_id: filled.then(|| "0b".into()), doctor_name: "دکتر نمونه".into() }
}

fn chooser_row(filled: bool) -> ChooserRow {
    ChooserRow { token: "t".into(), patient: patient(filled), booking: filled.then(|| slot(true)), warnings: vec!["sameDay"] }
}

fn confirm(action: Action, filled: bool, clash: Option<ClashView>) -> Card {
    Card::Confirm {
        token: "t".into(),
        action,
        patient: patient(filled),
        current: filled.then(|| slot(true)),
        proposed: filled.then(|| slot(false)),
        reasons: vec!["clash", "notChecked"],
        clash,
        last_synced_at: filled.then_some(1_800_000_000),
        changed: filled,
    }
}

fn done(action: Action, filled: bool) -> Card {
    Card::Done {
        action,
        patient: patient(filled),
        slot: slot(filled),
        undo_token: filled.then(|| "t".into()),
        undo_until: filled.then_some(1_800_000_000_000),
        automatic: filled,
        already: !filled,
    }
}

/// Every card, with and without its optional values.
fn cards() -> Vec<Card> {
    let alert = AlertRecord {
        entry_id: "0c".into(),
        patient_id: "0a".into(),
        category: "allergy".into(),
        severity: "critical".into(),
        title: "پنی‌سیلین".into(),
        details: String::new(),
        recorded_at: 1,
        sync_state: "synced".into(),
    };
    let doctor_clash = |filled: bool| ClashView::Doctor {
        slot: slot(filled),
        patient_name: "سارا نمونه".into(),
        file_number: filled.then_some(12),
        taken: vec![1_800_000_000_000],
    };
    vec![
        Card::Patient { patient: patient(true), alerts: vec![alert] },
        Card::Appointments { rows: vec![AppointmentView { id: "0d".into(), patient: patient(false), slot: slot(true) }], too_many: true },
        Card::NotFound { first_name: "سارا".into(), last_name: String::new() },
        Card::TooMany,
        Card::Chooser { asks: Asks::WhichPatient, rows: vec![chooser_row(true), chooser_row(false)], none_token: "n".into() },
        Card::Chooser { asks: Asks::MeantPatient, rows: vec![chooser_row(false)], none_token: "n".into() },
        Card::Chooser { asks: Asks::MeantDoctor, rows: vec![chooser_row(false)], none_token: "n".into() },
        confirm(Action::Create, true, Some(doctor_clash(true))),
        confirm(Action::Move, true, Some(doctor_clash(false))),
        confirm(Action::Create, false, Some(ClashView::Patient { slot: slot(false) })),
        confirm(Action::Cancel, false, None),
        done(Action::Create, true),
        done(Action::Move, false),
        Card::Cancelled { action: Action::Undo },
        Card::Denied { permission: "appointments.create".into() },
        Card::Failed { key: "assistant.errors.changed".into() },
        Card::DateChoice { options: vec!["2026-12-24".into()] },
        Card::TimeChoice { options: vec!["10:00".into(), "22:00".into()] },
    ]
}

/// Every payment card, with and without its optional values.
fn payments() -> Vec<PaymentCard> {
    let confirm = |filled: bool| PaymentCard::Confirm {
        token: "t".into(),
        patient: patient(filled),
        amount: 20_000_000.0,
        method: filled.then_some("cash"),
        debt: if filled { 5_000_000.0 } else { -10.0 },
        excess: if filled { 15_000_000.0 } else { 0.0 },
        repeated: filled.then(|| Repeated { at: 1_800_000_000_000, recorded_by: "سارا نمونه".into() }),
        changed: filled,
    };
    let recorded = |filled: bool| PaymentCard::Recorded {
        patient: patient(filled),
        amount: 20_000_000.0,
        method: "pos".into(),
        paid_at: 1_800_000_000_000,
        debt: 0.0,
        undo_token: filled.then(|| "t".into()),
        undo_until: filled.then_some(1_800_000_000_000),
    };
    let reasons = [FormReason::Refund, FormReason::Discount, FormReason::OtherDay, FormReason::Photo, FormReason::Amount, FormReason::Edit];
    let mut cards = vec![
        PaymentCard::Amount {
            patient: patient(true),
            options: vec![AmountOption { token: "t".into(), amount: 5_000_000.0, unit: Currency::Rial }],
            none_token: "n".into(),
        },
        confirm(true),
        confirm(false),
        recorded(true),
        recorded(false),
        PaymentCard::Undone { patient: patient(true), amount: 10.0, debt: 0.0 },
        PaymentCard::Cancelled { patient: patient(true), amount: 10.0 },
    ];
    cards.extend(reasons.map(|reason| PaymentCard::Form { patient: patient(true), reason, amount: Some(10.0), method: None }));
    cards
}

fn events() -> Vec<Event> {
    let mut events = vec![
        Event::Sent { text: "سلام".into(), images: 2 },
        Event::Working { tool: "search_patients" },
        Event::Text { text: "سلام".into() },
        Event::Notice { key: "assistant.reasons.unreachable".into(), retry: true },
        Event::Ended,
    ];
    events.extend(cards().into_iter().chain(payments().into_iter().map(Card::Payment)).map(|card| Event::Card { call_id: "c1".into(), card }));
    events
}

fn sent(event: Event) -> PhoneEvent {
    for_phone(event, Some(Currency::Toman))
}

fn suggestions() -> Vec<Suggestion> {
    vec![
        Suggestion::Today,
        Suggestion::Tomorrow,
        Suggestion::DoctorToday { doctor: "دکتر نمونه".into() },
        Suggestion::NextAppointment { patient: "سارا نمونه".into() },
        Suggestion::Book { patient: "سارا نمونه".into(), doctor: Some("دکتر نمونه".into()) },
        Suggestion::Book { patient: "سارا نمونه".into(), doctor: None },
        Suggestion::Text { text: "نوبت‌های امروز را نشان بده".into() },
    ]
}

fn part(filled: bool) -> Part {
    let message = StoredMessage {
        kind: "card".into(),
        text: String::new(),
        images: 2,
        voice_notes: 1,
        tool: "create_appointment".into(),
        outcome: "shown".into(),
        patient_id: filled.then(|| "0a".into()),
        appointment_id: filled.then(|| "0d".into()),
        clash_warning: filled,
        check_not_run: filled,
        missing_permission: String::new(),
        created_at: 1_800_000_000_000,
    };
    Part { messages: vec![message], from: 7, more: filled }
}

fn conversation(state: ConversationState, live: Vec<Event>) -> Conversation {
    Conversation { id: "0e".into(), state, part: part(state == ConversationState::Open), live: live.into_iter().map(sent).collect() }
}

fn frames() -> Vec<ToPhone> {
    let message = || Message::new("mobile.errors.tooManyAttempts").with("minutes", 15);
    let offer = || OfferedFile { file: 1, name: "نامه.pdf".into(), size: 5_000_000_000 };
    let speech_model = |filled: bool| SpeechModel {
        installed: filled,
        offer: filled.then(|| Offer { version: "1.0.0".into(), size: 133_000_000 }),
        downloading: filled.then_some(40),
    };
    let connected = |filled: bool| ToPhone::Connected {
        full_name: "User 10".into(),
        computer: "DESKTOP-TEST".into(),
        resume_secret: "00".into(),
        resumed: filled,
        last_seq: 9,
        last_request: 3,
        running: if filled { vec![2, 3] } else { Vec::new() },
        status: Status { offline: filled, can_create_patients: filled, photos: if filled { 3 } else { 0 }, voice: filled, speech_model: speech_model(filled) },
        conversation: filled.then(|| conversation(ConversationState::Open, events())),
        file_offer: filled.then(offer),
        phone_key: filled.then(|| "0a".into()),
        suggestions: filled,
    };
    let mut frames = vec![
        ToPhone::Welcome { computer: "DESKTOP-TEST".into(), mobile_allowed: true },
        ToPhone::QrShown,
        ToPhone::Refused { message: message() },
        ToPhone::Refused { message: Message::new("mobile.errors.notOpen") },
        connected(true),
        connected(false),
        ToPhone::Conversation(conversation(ConversationState::Busy, Vec::new())),
        ToPhone::Conversation(conversation(ConversationState::Ended, Vec::new())),
        ToPhone::Conversation(conversation(ConversationState::Gone, Vec::new())),
        ToPhone::Conversations { request: 7, items: vec![Listed { id: "0e".into(), title: "سلام".into(), updated_at: 1_800_000_000_000 }], more: true },
        ToPhone::Messages { request: 7, part: part(true) },
        ToPhone::Suggestions { request: 7, items: suggestions() },
        ToPhone::Done { request: 7 },
        ToPhone::Failed { request: 7, message: message() },
        ToPhone::Connectivity(Status { offline: true, can_create_patients: false, photos: 4, voice: true, speech_model: speech_model(true) }),
        ToPhone::Received { request: 7, bytes: 262_144 },
        ToPhone::Transcript { request: 7, text: "سلام".into() },
        ToPhone::FileAccepted { request: 7 },
        ToPhone::FileOffer(offer()),
        ToPhone::FileWithdrawn { file: 1, message: message() },
        ToPhone::Ended { message: Some(message()) },
        ToPhone::Ended { message: None },
        ToPhone::Pong,
    ];
    frames.extend(events().into_iter().map(|event| ToPhone::Assistant { conversation: "0e".into(), event: sent(event) }));
    frames
}

/// A new variant does not compile here: add it, raise the count in the test, and add it to the lists above.
fn frame_number(frame: &ToPhone) -> usize {
    match frame {
        ToPhone::Welcome { .. } => 0,
        ToPhone::QrShown => 1,
        ToPhone::Refused { .. } => 2,
        ToPhone::Connected { .. } => 3,
        ToPhone::Conversation(_) => 4,
        ToPhone::Assistant { .. } => 5,
        ToPhone::Done { .. } => 6,
        ToPhone::Failed { .. } => 7,
        ToPhone::Connectivity(_) => 8,
        ToPhone::Ended { .. } => 9,
        ToPhone::Pong => 10,
        ToPhone::Conversations { .. } => 11,
        ToPhone::Messages { .. } => 12,
        ToPhone::Received { .. } => 13,
        ToPhone::Transcript { .. } => 14,
        ToPhone::FileAccepted { .. } => 15,
        ToPhone::FileOffer(_) => 16,
        ToPhone::FileWithdrawn { .. } => 17,
        ToPhone::Suggestions { .. } => 18,
    }
}

fn event_number(event: &Event) -> usize {
    match event {
        Event::Sent { .. } => 0,
        Event::Working { .. } => 1,
        Event::Card { .. } => 2,
        Event::Text { .. } => 3,
        Event::Notice { .. } => 4,
        Event::Ended => 5,
    }
}

fn card_number(card: &Card) -> usize {
    match card {
        Card::Patient { .. } => 0,
        Card::Appointments { .. } => 1,
        Card::NotFound { .. } => 2,
        Card::TooMany => 3,
        Card::Chooser { .. } => 4,
        Card::Confirm { .. } => 5,
        Card::Done { .. } => 6,
        Card::Cancelled { .. } => 7,
        Card::Denied { .. } => 8,
        Card::Failed { .. } => 9,
        Card::DateChoice { .. } => 10,
        Card::TimeChoice { .. } => 11,
        // Payments: payments(). A form for a colleague is a card the phone does not know.
        Card::Payment(_) | Card::MemberForm { .. } => unreachable!(),
    }
}

fn numbers<T>(all: &[T], number: fn(&T) -> usize) -> usize {
    all.iter().map(number).collect::<HashSet<_>>().len()
}

/// Whether everything in `read` is in `sent` with the same value: the phone leaves out what it does not need.
fn is_part_of(read: &Value, sent: &Value) -> bool {
    match (read, sent) {
        (Value::Object(read), Value::Object(sent)) => {
            read.iter().all(|(key, value)| sent.get(key).is_some_and(|sent| is_part_of(value, sent)))
        }
        (Value::Array(read), Value::Array(sent)) => read.len() == sent.len() && read.iter().zip(sent).all(|(read, sent)| is_part_of(read, sent)),
        _ => read == sent,
    }
}

/// What the phone read, for the parts of a frame that go on to its screens.
fn shown(frame: phone::ToPhone) -> Value {
    let message = |message: phone::Message| {
        let mut shown = json!({ "key": message.key });
        if !message.params.is_empty() {
            shown["params"] = message.params.into();
        }
        shown
    };
    match frame {
        phone::ToPhone::Welcome(welcome) => {
            json!({ "type": "welcome", "computer": welcome.computer, "mobileAllowed": welcome.mobile_allowed })
        }
        phone::ToPhone::QrShown => json!({ "type": "qrShown" }),
        phone::ToPhone::Refused { message: refusal } => json!({ "type": "refused", "message": message(refusal) }),
        phone::ToPhone::Connected(connected) => {
            let mut shown = json!({
                "type": "connected", "computer": connected.computer, "resumeSecret": connected.resume_secret.expose(),
                "resumed": connected.resumed, "lastSeq": connected.last_seq, "lastRequest": connected.last_request,
                "running": connected.running, "conversation": connected.conversation, "fileOffer": connected.file_offer,
                "phoneKey": connected.phone_key.as_ref().map(|key| key.expose()), "suggestions": connected.suggestions,
            });
            let Value::Object(status) = json!(connected.status) else { panic!("an object") };
            shown.as_object_mut().unwrap().extend(status);
            shown
        }
        phone::ToPhone::Conversation(conversation) => with_type("conversation", json!(conversation)),
        phone::ToPhone::Conversations { request, items, more } => json!({ "type": "conversations", "request": request, "items": items, "more": more }),
        phone::ToPhone::Suggestions { request, items } => json!({ "type": "suggestions", "request": request, "items": items }),
        phone::ToPhone::Messages { request, part } => with_type("messages", json!({ "request": request, "messages": part.messages, "from": part.from, "more": part.more })),
        phone::ToPhone::Assistant { conversation, event } => json!({ "type": "assistant", "conversation": conversation, "event": event }),
        phone::ToPhone::Done { request } => json!({ "type": "done", "request": request }),
        phone::ToPhone::Failed { request, message: failure } => json!({ "type": "failed", "request": request, "message": message(failure) }),
        phone::ToPhone::Connectivity(status) => with_type("connectivity", json!(status)),
        phone::ToPhone::Received { request, bytes } => json!({ "type": "received", "request": request, "bytes": bytes }),
        phone::ToPhone::Transcript { request, text } => json!({ "type": "transcript", "request": request, "text": text }),
        phone::ToPhone::FileAccepted { request } => json!({ "type": "fileAccepted", "request": request }),
        phone::ToPhone::FileOffer(offer) => with_type("fileOffer", json!(offer)),
        phone::ToPhone::FileWithdrawn { file, message: reason } => json!({ "type": "fileWithdrawn", "file": file, "message": message(reason) }),
        phone::ToPhone::Ended { message: reason } => json!({ "type": "ended", "message": reason.map(message) }),
        phone::ToPhone::Pong => json!({ "type": "pong" }),
    }
}

fn with_type(name: &str, mut frame: Value) -> Value {
    frame["type"] = name.into();
    frame
}

#[test]
fn the_phone_reads_every_frame() {
    assert_eq!((numbers(&frames(), frame_number), numbers(&events(), event_number), numbers(&cards(), card_number)), (19, 6, 12));
    for (seq, frame) in (1..).zip(frames()) {
        // Numbered or not, as the link sends it.
        let numbered = Numbered { seq, frame: &frame };
        for (sent, seq) in [(serde_json::to_value(&frame).unwrap(), None), (serde_json::to_value(numbered).unwrap(), Some(seq))] {
            let read = serde_json::from_slice::<phone::Numbered>(&serde_json::to_vec(&sent).unwrap());
            let read = read.unwrap_or_else(|e| panic!("{e}: {sent}"));
            assert_eq!(read.seq, seq);
            let read = shown(read.frame);
            assert!(is_part_of(&read, &sent), "sent {sent}\nread {read}");
        }
    }
}

/// A computer from before the speech model says nothing of it: the phone must not ask such a one to download it.
#[test]
fn an_older_computer_has_no_speech_model() {
    let status: phone::Status = serde_json::from_value(json!({ "offline": false, "canCreatePatients": true, "photos": 3, "voice": true })).unwrap();
    assert_eq!(status.speech_model, None);
}

/// AC-105: what an older phone app does not know does not end the link; it knows that there is something.
#[test]
fn a_card_the_phone_does_not_know_is_read() {
    let sent = |event: Value| json!({ "type": "assistant", "conversation": "0e", "event": event });
    let read = |event| shown(serde_json::from_value(sent(event)).unwrap())["event"].clone();
    let card = read(json!({ "kind": "card", "callId": "c1", "card": { "type": "tomorrow", "rows": [1] } }));
    assert_eq!(card, json!({ "kind": "card", "callId": "c1", "card": { "type": "unknown" } }));
    assert_eq!(read(json!({ "kind": "tomorrow", "text": "x" })), json!({ "kind": "unknown" }));
}
