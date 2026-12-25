//! What an empty conversation suggests to ask, here and on the phone. The facts come from the local database: the
//! appointments of today and tomorrow, the patients of late, and what the colleague's latest conversations were
//! about, each only as far as their role lets the assistant tell it. The assistant then writes sentences about them, in
//! a turn outside every conversation: none is created, and nothing of it is stored here.
//!
//! The question holds handles instead of names, no time and no text of a conversation (the disclosure says that the app
//! adds no names); the names are put into the sentences here.

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::appointments;
use crate::assistant;
use crate::assistant_history::{id_bytes, internal, user_bytes, KIND_CARD};
use crate::assistant_run::{self as run, Env};
use crate::assistant_server::{Request, TurnReply, TurnStatus};
use crate::assistant_tools::{self as tools, Handles, Target, Tool};
use crate::message::Message;

/// Suggestions at once, at most.
const MAX_ITEMS: usize = 4;
/// Fewer sentences than this are no list of examples, but some other answer.
const MIN_SENTENCES: usize = 2;
const MAX_SENTENCE_CHARS: usize = 200;
/// The same facts are not asked about again for this long.
const KEPT_MS: i64 = 30 * 60_000;
/// Conversations, patients and doctors the facts look at, at most.
const CONVERSATIONS: i64 = 10;
const PATIENTS: usize = 6;
const DOCTORS: usize = 2;
/// What was done of late, at most.
const RECENT: usize = 5;
/// A patient seen within this time is one of late.
const LATELY_MS: i64 = 30 * 24 * 60 * 60_000;

/// One suggestion: a fact found here, which the phone puts into words, or a finished sentence.
#[derive(Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(Debug))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Suggestion {
    /// There are appointments today or tomorrow.
    Today,
    Tomorrow,
    /// The doctor has appointments today.
    DoctorToday { doctor: String },
    /// The patient has an appointment ahead.
    NextAppointment { patient: String },
    /// The patient has none; `doctor` saw them last.
    Book { patient: String, doctor: Option<String> },
    /// Written by the assistant.
    Text { text: String },
}

type Id = [u8; 16];

#[derive(Clone, PartialEq)]
struct Person {
    id: Id,
    name: String,
}

#[derive(Clone, PartialEq)]
struct PatientFact {
    patient: Person,
    /// The doctor of their latest appointment.
    doctor: Option<Person>,
    /// Whether they have an appointment ahead; None if the role may not see appointments.
    ahead: Option<bool>,
}

/// What the suggestions are about. No `Debug`: names never reach a log.
#[derive(Clone, PartialEq, Default)]
struct Facts {
    today: usize,
    tomorrow: usize,
    /// With their appointments of today, the most first.
    doctors: Vec<(Person, usize)>,
    patients: Vec<PatientFact>,
    /// What the latest conversations did, newest first, and for which of `patients`.
    recent: Vec<(&'static str, Id)>,
    may_book: bool,
}

/// The facts asked about last and what came of it, kept with the colleague's live conversations.
pub struct Suggested {
    facts: Facts,
    language: String,
    at: i64,
    sentences: Vec<Suggestion>,
}

/// What to show at once, and what to ask the assistant for something better.
pub struct Start {
    pub items: Vec<Suggestion>,
    pub question: Option<Question>,
}

pub struct Question {
    pub request: Request,
    handles: Handles,
    facts: Facts,
}

/// Reads the facts now. The assistant is asked about them only once in a while.
pub fn start(env: &Env, kept: &mut Option<Suggested>, role_id: &str, language: &str, time_zone: &str) -> Result<Start, Message> {
    let facts = facts(env)?;
    let same = |kept: &&Suggested| kept.facts == facts && kept.language == language && (0..KEPT_MS).contains(&(env.now - kept.at));
    if let Some(kept) = kept.as_ref().filter(same) {
        let items = if kept.sentences.is_empty() { facts.items() } else { kept.sentences.clone() };
        return Ok(Start { items, question: None });
    }
    let items = facts.items();
    if facts.is_empty() {
        return Ok(Start { items, question: None });
    }
    let mut handles = Handles::default();
    let request = assistant::question(env, facts.question(&mut handles), role_id, language, time_zone)?;
    *kept = Some(Suggested { facts: facts.clone(), language: language.to_owned(), at: env.now, sentences: Vec::new() });
    Ok(Start { items, question: Some(Question { request, handles, facts }) })
}

impl Question {
    /// The sentences of the answer, kept for the same facts; empty if it is no list of examples. Without an answer
    /// the next empty conversation asks again.
    pub fn finish(self, kept: &mut Option<Suggested>, reply: Option<&TurnReply>) -> Vec<Suggestion> {
        let asked = |kept: &Suggested| kept.facts == self.facts;
        let Some(reply) = reply else {
            kept.take_if(|kept| asked(kept));
            return Vec::new();
        };
        let sentences = self.sentences(reply);
        if let Some(kept) = kept.as_mut().filter(|kept| asked(kept)) {
            kept.sentences = sentences.clone();
        }
        sentences
    }

    fn sentences(&self, reply: &TurnReply) -> Vec<Suggestion> {
        if reply.status != TurnStatus::Completed || !assistant::answers(reply, &self.request) {
            return Vec::new();
        }
        let mut sentences: Vec<String> = Vec::new();
        for line in reply.assistant_message.lines() {
            let text = self.handles.substitute(without_marker(line), |target| self.facts.name(target));
            let unknown_handle = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(tools::looks_like_handle);
            if !text.is_empty() && !unknown_handle && text.chars().count() <= MAX_SENTENCE_CHARS && !sentences.contains(&text) {
                sentences.push(text);
            }
        }
        if sentences.len() < MIN_SENTENCES {
            return Vec::new();
        }
        sentences.into_iter().take(MAX_ITEMS).map(|text| Suggestion::Text { text }).collect()
    }
}

/// `line` without the bullet or number of a list, and without quotes around it.
fn without_marker(line: &str) -> &str {
    let line = line.trim();
    let number = line.trim_start_matches(char::is_numeric);
    let line = match number.strip_prefix(['.', ')', '-']) {
        Some(rest) if number.len() < line.len() => rest,
        _ => line.trim_start_matches(['-', '*', '•']),
    };
    line.trim().trim_matches(['"', '«', '»', '“', '”']).trim()
}

fn facts(env: &Env) -> Result<Facts, Message> {
    let allowed = tools::allowed_tools(&tools::fresh_permissions(env.db, env.user_id)?);
    let may = |tool| allowed.contains(&tools::spec_of(tool).name);
    let (sees_patients, sees_appointments) = (may(Tool::SearchPatients), may(Tool::ListDayAppointments));
    let mut facts = Facts { may_book: may(Tool::CreateAppointment), ..Facts::default() };
    // Every patient that may be suggested, the likeliest first.
    let mut patients: Vec<Id> = Vec::new();

    let done = if sees_patients { recent_cards(env)? } else { Vec::new() };
    patients.extend(done.iter().map(|(_, patient)| *patient));
    if sees_appointments {
        let ((start, end), _) = run::local_day(env, env.now)?;
        let ((_, next_end), _) = run::local_day(env, end)?;
        let today = appointments::list(env.db, start, end, None)?;
        let tomorrow = appointments::list(env.db, end, next_end, None)?;
        (facts.today, facts.tomorrow) = (today.len(), tomorrow.len());
        for doctor in today.iter().filter_map(|a| id_bytes(a.doctor_id.as_deref()?)) {
            if let Some((_, count)) = facts.doctors.iter_mut().find(|(known, _)| known.id == doctor) {
                *count += 1;
            } else if let Some(person) = person(env, Target::Doctor(doctor), doctor) {
                facts.doctors.push((person, 1));
            }
        }
        facts.doctors.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        facts.doctors.truncate(DOCTORS);
        let ahead = today.iter().chain(&tomorrow).filter(|a| a.scheduled_at >= env.now);
        patients.extend(ahead.filter_map(|a| id_bytes(&a.patient_id)));
        patients.extend(seen_lately(env)?);
    }
    if sees_patients {
        for id in patients {
            if facts.patients.len() == PATIENTS {
                break;
            }
            if facts.patients.iter().any(|known| known.patient.id == id) {
                continue;
            }
            let Some(patient) = person(env, Target::Patient(id), id) else { continue };
            let (doctor, ahead) = if sees_appointments { latest_appointment(env, &id)? } else { (None, None) };
            facts.patients.push(PatientFact { patient, doctor, ahead });
        }
    }
    facts.recent = done
        .into_iter()
        .filter_map(|(tool, patient)| Some((tools::find(&tool)?.name, patient)))
        .filter(|(tool, patient)| allowed.contains(tool) && facts.patients.iter().any(|known| known.patient.id == *patient))
        .take(RECENT)
        .collect();
    Ok(facts)
}

fn person(env: &Env, target: Target, id: Id) -> Option<Person> {
    let name = run::display_name(env.db, target, env.zone)?.trim().to_owned();
    (!name.is_empty()).then_some(Person { id, name })
}

/// The tools whose cards the colleague's latest conversations show, with their patient, newest first, each pair once.
fn recent_cards(env: &Env) -> Result<Vec<(String, Id)>, Message> {
    let mut statement = env
        .db
        .prepare(
            "SELECT tool, patient_id FROM ai_messages
             WHERE kind = ?2 AND patient_id IS NOT NULL AND conversation_id IN
                (SELECT id FROM ai_conversations WHERE user_id = ?1 ORDER BY updated_at DESC, id LIMIT ?3)
             GROUP BY tool, patient_id ORDER BY max(created_at) DESC, max(seq) DESC LIMIT ?4",
        )
        .map_err(internal)?;
    let rows = statement
        .query_map(params![user_bytes(env.user_id)?, KIND_CARD, CONVERSATIONS, 4 * PATIENTS as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// The patients whose appointment was within `LATELY_MS`, the latest first.
fn seen_lately(env: &Env) -> Result<Vec<Id>, Message> {
    let mut statement = env
        .db
        .prepare(
            "SELECT patient_id FROM appointments WHERE deleted_at IS NULL AND scheduled_at >= ?1 AND scheduled_at < ?2
             GROUP BY patient_id ORDER BY max(scheduled_at) DESC LIMIT ?3",
        )
        .map_err(internal)?;
    let rows = statement.query_map(params![env.now - LATELY_MS, env.now, 2 * PATIENTS as i64], |row| row.get(0)).map_err(internal)?;
    rows.collect::<rusqlite::Result<_>>().map_err(internal)
}

/// The doctor of the patient's latest appointment, and whether that one is ahead.
fn latest_appointment(env: &Env, patient: &Id) -> Result<(Option<Person>, Option<bool>), Message> {
    let latest: Option<(Option<Id>, i64)> = env
        .db
        .query_row(
            "SELECT doctor_id, scheduled_at FROM appointments WHERE patient_id = ?1 AND deleted_at IS NULL ORDER BY scheduled_at DESC LIMIT 1",
            [patient],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((doctor, at)) = latest else { return Ok((None, Some(false))) };
    Ok((doctor.and_then(|id| person(env, Target::Doctor(id), id)), Some(at >= env.now)))
}

impl Facts {
    fn is_empty(&self) -> bool {
        self.today == 0 && self.tomorrow == 0 && self.patients.is_empty()
    }

    fn name(&self, target: Target) -> Option<String> {
        let mut doctors = self.doctors.iter().map(|(doctor, _)| doctor).chain(self.patients.iter().filter_map(|fact| fact.doctor.as_ref()));
        let person = match target {
            Target::Patient(id) => self.patients.iter().map(|fact| &fact.patient).find(|patient| patient.id == id),
            Target::Doctor(id) => doctors.find(|doctor| doctor.id == id),
            Target::Appointment(_) => None,
        };
        person.map(|person| person.name.clone())
    }

    /// The facts as suggestions, the kinds mixed.
    fn items(&self) -> Vec<Suggestion> {
        let mut doctors = self.doctors.iter().map(|(doctor, _)| Suggestion::DoctorToday { doctor: doctor.name.clone() });
        let mut ahead = self
            .patients
            .iter()
            .filter(|fact| fact.ahead == Some(true))
            .map(|fact| Suggestion::NextAppointment { patient: fact.patient.name.clone() });
        let mut book = self.patients.iter().filter(|fact| self.may_book && fact.ahead == Some(false)).map(|fact| Suggestion::Book {
            patient: fact.patient.name.clone(),
            doctor: fact.doctor.as_ref().map(|doctor| doctor.name.clone()),
        });
        let today = (self.today > 0).then_some(Suggestion::Today);
        let tomorrow = (self.tomorrow > 0).then_some(Suggestion::Tomorrow);
        let order = [
            doctors.next().or(today.clone()),
            ahead.next(),
            book.next(),
            tomorrow,
            ahead.next(),
            book.next(),
            doctors.next(),
            today,
        ];
        let mut items: Vec<Suggestion> = Vec::new();
        for item in order.into_iter().flatten() {
            if !items.contains(&item) {
                items.push(item);
            }
        }
        items.truncate(MAX_ITEMS);
        items
    }

    /// The question for the assistant, with a handle for every name.
    fn question(&self, handles: &mut Handles) -> String {
        let mut handle = |target| handles.handle(target).unwrap_or_default();
        let mut lines = vec![
            format!(
                "Write {MAX_ITEMS} short example messages that I could send you next in this app, so that I can pick one. \
                 Reply with only the messages, one per line, without numbers or quotes. Call no tool for this. \
                 Each is a request to you in my own words, in my language, of at most 12 words, about something below that your tools can do, \
                 and no two are alike. Write the handles exactly as given. Never make up a name, a date or a time."
            ),
        ];
        for (day, count) in [("today", self.today), ("tomorrow", self.tomorrow)] {
            if count > 0 {
                lines.push(format!("Appointments in the clinic {day}: {count}."));
            }
        }
        for (doctor, count) in &self.doctors {
            lines.push(format!("Doctor {} has {count} of today's appointments.", handle(Target::Doctor(doctor.id))));
        }
        for fact in &self.patients {
            let patient = handle(Target::Patient(fact.patient.id));
            let with = fact.doctor.as_ref().map(|doctor| format!(", the latest one with doctor {}", handle(Target::Doctor(doctor.id)))).unwrap_or_default();
            lines.push(match fact.ahead {
                Some(true) => format!("Patient {patient} has an appointment ahead{with}."),
                Some(false) => format!("Patient {patient} has no appointment ahead{with}."),
                None => format!("Patient {patient} is one I worked with lately."),
            });
        }
        for (tool, patient) in &self.recent {
            lines.push(format!("In a recent conversation I used {tool} for patient {}.", handle(Target::Patient(*patient))));
        }
        lines.join("\n")
    }
}
