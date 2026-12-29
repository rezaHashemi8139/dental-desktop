//! A computer for testing the phone app itself (SEC-022, E-5): the real phone bridge, assistant and local
//! database, with a scripted AI server and invented people, without the desktop app around them. It listens
//! on loopback only, as every bridge of a test build, with the tests' own server key:
//!
//!   cargo test --lib phone_test_host -- --ignored --nocapture
//!
//! Log in as `user10` with `phone_bridge::tests::PASSWORD`. Every message proposes a booking, an hour later each
//! time. An empty conversation gets the suggestions of its database, then two sentences of the scripted assistant. `DENTAL_PHONE_TEST_MINUTES`: how long it runs (10). `DENTAL_PHONE_TEST_PORT`: a fixed port that
//! is passed on to the bridge's own. `DENTAL_PHONE_TEST_CONTROL`: a port where the phone's QR tests ask for more
//! computers and play the colleague in front of them (`command`).

use std::io::{self, BufRead as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::assistant_server::{AssistantServer, ScriptedReply, ScriptedServer, ScriptedTurn, ToolCall, TurnReply, TurnStatus};
use crate::lan_channel::tests::{identity, server_key, CLINIC};
use crate::phone_bridge::tests::PASSWORD;
use crate::phone_channel::{FromPhone, ToPhone};

const USER: [u8; 16] = [10; 16];
const DOCTOR: [u8; 16] = [0xd; 16];
const CURRENCY: Option<assistant_payment::Currency> = Some(assistant_payment::Currency::Toman);

struct TestHost {
    clinic: Arc<Clinic>,
    /// The text of the QR code on this computer's screen.
    code: Mutex<Option<String>>,
    mobile_allowed: AtomicBool,
    /// How long every request waits before it runs.
    slow_ms: AtomicU64,
    files_allowed: AtomicBool,
    /// The last word on the newest file from the phone and to it.
    files: Mutex<(Option<phone_files::FileView>, Option<phone_files::FileView>)>,
}

struct Clinic {
    session: Mutex<Option<Session>>,
    live: Mutex<assistant::Live>,
    /// A new one for each conversation: the script names handles by their order in it.
    server: Mutex<Arc<ScriptedServer>>,
}

impl Clinic {
    /// The database of an invented clinic: a colleague who must confirm bookings, a doctor and a patient.
    fn new(installation: u8) -> Self {
        let dir = std::env::temp_dir().join(format!("dental-phone-test-{}-{installation}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[23u8; 32]).unwrap();
        localdb::record_login(&db, &USER, "user10", "", localdb::ROLE_MANAGER, 1).unwrap();
        localdb::add_user(&db, &DOCTOR, "dr", "دکتر نمونه", true, 1).unwrap();
        let mut info = SessionInfo {
            user_id: hex::encode(USER),
            username: "user10".into(),
            full_name: "User 10".into(),
            role: localdb::ROLE_MANAGER.into(),
            permissions: roles::all(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        };
        let permissions = roles::all().into_iter().filter(|p| p != roles::AI_APPOINTMENTS_AUTO_CREATE).collect();
        let role = roles::RoleInput { name: "Front".into(), description: String::new(), permissions };
        let role = roles::save(&db, &info, None, &role, 1).unwrap();
        localdb::set_role(&db, &USER, &role.id).unwrap();
        info.role = role.id;
        let patient = json!({
            "identity": "0012345679", "firstName": "سارا", "lastName": "نمونه", "fatherName": "", "birthDate": "", "gender": "", "bloodType": "",
            "phone": "09120001234", "landline": "", "email": "", "address": "", "medicalNotes": "",
        });
        patients::save_patient(&db, None, &serde_json::from_value(patient).unwrap(), 1).unwrap();
        Self { session: Mutex::new(Some(Session::for_tests(info, db))), live: Mutex::default(), server: Mutex::new(Arc::new(script())) }
    }

    /// `with_conversation` without the app's window.
    fn with_conversation<T>(
        &self,
        phone: &phone_bridge::Phone,
        caller: Caller,
        key: &[u8; 16],
        work: impl FnOnce(&mut assistant::Conversation, &assistant_run::Env) -> Result<T, Message>,
    ) -> Result<T, Message> {
        let guard = self.session.lock().unwrap();
        let attached = Some(phone).filter(|phone| phone.conversation() == Some(*key));
        let calendar = assistant_dates::Calendar::Persian;
        let (result, events) =
            in_conversation(unlocked(guard.as_ref())?, &mut self.live.lock().unwrap(), caller, attached, key, calendar, None, CURRENCY, work)?;
        for event in events {
            if let Some(phone) = attached {
                phone.send(ToPhone::Assistant { conversation: hex::encode(key), event: phone_cards::for_phone(event, CURRENCY) });
            }
        }
        result
    }

    /// Runs `work` on the open session and its live conversations.
    fn with_live<T>(&self, work: impl FnOnce(&Session, &mut assistant::Live) -> Result<T, Message>) -> Result<T, Message> {
        let guard = self.session.lock().unwrap();
        work(unlocked(guard.as_ref())?, &mut self.live.lock().unwrap())
    }

    fn new_conversation(&self, phone: &phone_bridge::Phone) -> Result<(), Message> {
        let id = self.with_live(|session, live| {
            Caller::Phone(phone).check(session)?;
            phone_conversations::may_leave(session, live, phone, None)?;
            assistant_history::create_conversation(&session.db, &session.info.user_id, assistant_history::ORIGIN_PHONE, clock::now_millis())
        })?;
        *self.server.lock().unwrap() = Arc::new(script());
        phone.attach(id);
        phone.send(ToPhone::Conversation(phone_channel::Conversation::empty(hex::encode(id))));
        Ok(())
    }

    /// `suggest` without the app's window: the scripted assistant always writes the same two sentences.
    fn suggest(&self, phone: &phone_bridge::Phone, id: u64) -> Result<(), Message> {
        let caller = Caller::Phone(phone);
        let started = self.with_live(|session, live| {
            caller.check(session)?;
            start_suggesting(session, live, caller, assistant_dates::Calendar::Persian, PHONE_LANGUAGE, "")
        })?;
        phone.send(ToPhone::Suggestions { request: id, items: started.items });
        let Some(question) = started.question else { return Ok(()) };
        let answer = completed("نوبت‌های امروز را نشان بده\nبرای فردا چه نوبت‌هایی داریم؟");
        let server = ScriptedServer::new(vec![ScriptedTurn { replies: vec![answer] }]);
        let reply = tauri::async_runtime::block_on(server.send("", &question.request, Duration::from_secs(1)));
        let items = self.with_live(|_, live| Ok(question.finish(&mut live.suggested, reply.as_ref().ok())))?;
        phone.send(ToPhone::Suggestions { request: id, items });
        Ok(())
    }

    /// `phone_request` without the app's window.
    fn request(&self, phone: &phone_bridge::Phone, id: u64, frame: FromPhone) -> Result<(), Message> {
        let caller = Caller::Phone(phone);
        match &frame {
            FromPhone::NewConversation => return self.new_conversation(phone),
            FromPhone::Suggestions => return self.suggest(phone, id),
            FromPhone::Conversations { after } => {
                let (items, more) = self.with_live(|session, _| phone_history::page(&session.db, &session.info.user_id, after.as_ref()))?;
                phone.send(ToPhone::Conversations { request: id, items, more });
                return Ok(());
            }
            FromPhone::Messages { conversation, before } => {
                let key = conversation_id(conversation)?;
                let part = self.with_live(|session, _| {
                    phone_history::part(&session.db, &key, &session.info.user_id, *before, phone_channel::MAX_PART_BYTES)
                })?;
                phone.send(ToPhone::Messages { request: id, part });
                return Ok(());
            }
            FromPhone::Open { conversation } => {
                let key = conversation_id(conversation)?;
                let (let_go, _) = self.with_live(|session, live| {
                    phone_conversations::may_leave(session, live, phone, Some(key))?;
                    Ok(send_opening(phone, phone_conversations::show(session, live, phone, key, clock::now_millis())?))
                })?;
                phone.let_go(let_go);
                return Ok(());
            }
            FromPhone::Delete { conversation } => {
                let key = conversation_id(conversation)?;
                self.with_live(|session, live| phone_conversations::delete(session, live, key))?;
                return if phone.shown() == Some(key) { self.new_conversation(phone) } else { Ok(()) };
            }
            _ => {}
        }
        let key = phone.conversation().ok_or_else(|| Message::new("assistant.errors.conversationNotFound"))?;
        let fresh = assistant_run::Freshness::Fresh;
        let step = match frame {
            FromPhone::Send { text, time_zone, photos } => {
                let photos = photos_of(phone.take_attachments(&photos)?)?;
                self.with_conversation(phone, caller, &key, |c, env| {
                    c.photos = photos;
                    c.send(env, &text, true, localdb::ROLE_STAFF, PHONE_LANGUAGE, &time_zone)
                })?
            }
            // Without a server: the text says how large the sound was.
            FromPhone::Transcribe { attachment, .. } => {
                let attached = phone.take_attachments(&[attachment])?;
                let text = format!("heard {} bytes", attached[0].data.len());
                clip_of(attached)?;
                phone.send(ToPhone::Transcript { request: id, text });
                return Ok(());
            }
            FromPhone::Decide { token, payment: Some(tap), .. } => {
                self.with_conversation(phone, caller, &key, |c, env| c.pay(env, &token, &click_of(tap)))?
            }
            FromPhone::Decide { token, confirm, payment: None } => {
                match self.with_conversation(phone, caller, &key, |c, env| c.decide(env, &token, confirm, None))? {
                    assistant::Step::NeedsSync(_) => self.with_conversation(phone, caller, &key, |c, env| c.decide(env, &token, confirm, Some(fresh)))?,
                    step => step,
                }
            }
            FromPhone::Undo { token } => {
                self.with_conversation(phone, caller, &key, |c, env| c.undo(env, &token))?;
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.drive(phone, &key, step)
    }

    /// `assistant_drive` with the scripted server.
    fn drive(&self, phone: &phone_bridge::Phone, key: &[u8; 16], mut step: assistant::Step) -> Result<(), Message> {
        use assistant::Step;
        let server = Arc::clone(&self.server.lock().unwrap());
        loop {
            step = match step {
                Step::Send(turn) => {
                    let reply = tauri::async_runtime::block_on(server.send("", &turn, Duration::from_secs(1)));
                    self.with_conversation(phone, Caller::Turn, key, |c, env| c.on_reply(env, &turn, reply))?
                }
                Step::NeedsSync(turn) => {
                    self.with_conversation(phone, Caller::Turn, key, |c, env| c.resume(env, turn, assistant_run::Freshness::Fresh))?
                }
                _ => return Ok(()),
            };
        }
    }

    fn forget_phones(&self) {
        self.session.lock().unwrap().as_ref().unwrap().db.execute("DELETE FROM phone_keys", []).unwrap();
    }

    fn appointments(&self) -> i64 {
        let guard = self.session.lock().unwrap();
        let db = &guard.as_ref().unwrap().db;
        db.query_row("SELECT count(*) FROM appointments WHERE deleted_at IS NULL", [], |row| row.get(0)).unwrap()
    }
}

impl phone_bridge::Host for TestHost {
    fn verify_password(&self, _: &phone_bridge::Wanted, password: &str) -> Result<(), Message> {
        if password == PASSWORD { Ok(()) } else { Err(Message::new(auth::WRONG_PASSWORD)) }
    }
    fn remember_phone(&self, user_id: &str, device: &phone_keys::Device) -> Option<phone_keys::NewKey> {
        println!("login of {:?}", device.about);
        self.clinic.with_live(|session, _| phone_keys::remember(&session.db, user_id, device, clock::now_millis())).ok()
    }
    fn knows_phone(&self, user_id: &str, key: &phone_channel::PhoneKey, about: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
        println!("QR request of {about:?}");
        self.clinic.with_live(|session, _| phone_keys::is_known(&session.db, user_id, key, about))
    }
    fn phone_came(&self, user_id: &str, stored: &phone_keys::StoredId, about: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
        self.clinic.with_live(|session, _| phone_keys::came(&session.db, user_id, stored, about, clock::now_millis()))
    }
    fn link_changed(&self) {}
    fn mobile_allowed(&self) -> bool {
        self.mobile_allowed.load(Ordering::SeqCst)
    }
    fn files_allowed(&self) -> bool {
        self.files_allowed.load(Ordering::SeqCst)
    }
    fn show_file(&self, file: &phone_files::FileView) {
        let mut files = self.files.lock().unwrap();
        let newest = match file.direction {
            phone_files::Direction::FromPhone => &mut files.0,
            phone_files::Direction::ToPhone => &mut files.1,
        };
        *newest = Some(file.clone());
    }
    fn connected(&self, phone: &phone_bridge::Phone) -> phone_bridge::Opened {
        let (opening, seen) = self
            .clinic
            .with_live(|session, live| Ok((phone_conversations::on_connect(session, live, phone, clock::now_millis())?, phone.last_seq())))
            .unwrap();
        let conversation = opening.map(|opening| {
            phone.let_go(opening.let_go);
            opening.conversation
        });
        phone_bridge::Opened { conversation, seen }
    }
    fn status(&self) -> phone_channel::Status {
        phone_channel::Status { offline: false, can_create_patients: true, photos: 3, voice: true, ..Default::default() }
    }
    fn request(&self, phone: phone_bridge::Phone, request: phone_channel::Request, running: phone_bridge::Running) {
        let clinic = Arc::clone(&self.clinic);
        let slow = Duration::from_millis(self.slow_ms.load(Ordering::SeqCst));
        thread::spawn(move || {
            let phone_channel::Request { id, frame } = request;
            thread::sleep(slow);
            let result = clinic.request(&phone, id, frame);
            println!("request {id}: {}, appointments: {}", if result.is_ok() { "done" } else { "failed" }, clinic.appointments());
            phone.send(match result {
                Ok(()) => ToPhone::Done { request: id },
                Err(message) => ToPhone::Failed { request: id, message },
            });
            drop(running);
        });
    }
    fn record(&self, _: &str, event: phone_bridge::Event) {
        println!("event: {event:?}");
    }
    fn show_qr(&self, screen: Option<phone_bridge::QrScreen>) {
        *self.code.lock().unwrap() = screen.map(|screen| screen.text);
    }
    fn call_attention(&self) {}
    fn detached(&self, conversation: [u8; 16]) {
        let voided = self.clinic.with_live(|session, live| live.void_buttons(&session.db, &conversation, &session.info.user_id, clock::now_millis()));
        println!("detached: {}", if voided.is_ok() { "voided" } else { "locked" });
    }
    fn is_idle(&self, conversation: [u8; 16]) -> bool {
        !self.clinic.live.lock().unwrap().is_busy(&conversation, clock::now_millis())
    }
    fn take_over(&self, phone: &phone_bridge::Phone) {
        let taken = self.clinic.with_live(|session, live| {
            let opening = phone_conversations::take_over(session, live, phone, clock::now_millis())?;
            Ok(opening.map(|opening| send_opening(phone, opening)))
        });
        if let Ok(Some((let_go, _))) = taken {
            phone.let_go(let_go);
        }
    }
}

/// The assistant's last word in a turn of one step.
fn completed(text: &str) -> ScriptedReply {
    ScriptedReply::Reply(TurnReply {
        turn_id: Vec::new(),
        status: TurnStatus::Completed,
        step: 1,
        assistant_message: text.into(),
        tool_calls: Vec::new(),
        failure_reason: String::new(),
        transcript: String::new(),
        expires_at: i64::MAX,
    })
}

/// Every message searches the patient and proposes a booking tomorrow, from 9:00 an hour later each time.
fn script() -> ScriptedServer {
    let reply = |status, step, text: &str, tool_calls| {
        ScriptedReply::Reply(TurnReply {
            turn_id: Vec::new(),
            status,
            step,
            assistant_message: text.into(),
            tool_calls,
            failure_reason: String::new(),
            transcript: String::new(),
            expires_at: i64::MAX,
        })
    };
    let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall { call_id: id.into(), name: name.into(), arguments_json: arguments.to_string() };
    let turn = |n: u32| {
        let booking = json!({ "patient": "{{h0}}", "date": { "relativeDays": 1 }, "time": format!("{:02}:00", 9 + n) });
        ScriptedTurn {
            replies: vec![
                reply(TurnStatus::ToolCallsRequired, 1, "", vec![call(&format!("s{n}"), "search_patients", json!({ "name": "سارا نمونه" }))]),
                reply(TurnStatus::ToolCallsRequired, 2, "", vec![call(&format!("b{n}"), "create_appointment", booking)]),
                reply(TurnStatus::Completed, 9, "انجام شد", Vec::new()),
            ],
        }
    };
    ScriptedServer::new((0..12).map(turn).collect())
}

/// Passes links of `port` on to the bridge's own port, both on loopback.
fn forward(port: u16, to: u16) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    thread::spawn(move || {
        for phone in listener.incoming().flatten() {
            let Ok(bridge) = TcpStream::connect((Ipv4Addr::LOCALHOST, to)) else { continue };
            let copy = |mut from: TcpStream, mut to: TcpStream| {
                thread::spawn(move || {
                    let _ = io::copy(&mut from, &mut to);
                    let _ = to.shutdown(std::net::Shutdown::Write);
                });
            };
            copy(phone.try_clone().unwrap(), bridge.try_clone().unwrap());
            copy(bridge, phone);
        }
    });
}

/// One computer with `user10` logged in, with a certified key of its own.
struct Served {
    bridge: phone_bridge::PhoneBridge,
    host: Arc<TestHost>,
    user: phone_bridge::Wanted,
    locked: bool,
}

fn serve(installation: u8) -> Served {
    let clinic = Arc::new(Clinic::new(installation));
    let epoch = clinic.session.lock().unwrap().as_ref().unwrap().data_epoch();
    let identity = identity(&server_key().0, CLINIC, installation, USER[0], clock::now_millis() / 1000 + 86_400);
    let user = phone_bridge::Wanted {
        full_name: identity.certificate.full_name.clone(),
        user_id: hex::encode(&identity.certificate.user_id),
        identity,
        epoch,
        mobile_allowed: true,
    };
    let host = Arc::new(TestHost {
        clinic,
        code: Mutex::default(),
        mobile_allowed: AtomicBool::new(true),
        slow_ms: AtomicU64::new(0),
        files_allowed: AtomicBool::new(true),
        files: Mutex::default(),
    });
    let bridge = phone_bridge::PhoneBridge::start(Arc::clone(&host) as Arc<dyn phone_bridge::Host>, "DESKTOP-TEST".into()).unwrap();
    bridge.apply(Some(user.clone()));
    Served { bridge, host, user, locked: false }
}

/// What the colleague does at a computer, for the phone's QR tests: `new` starts another computer and answers
/// its port; `code`, `cancel`, `lock`, `unlock`, `role` (takes `mobile.use` away), `slow` (each request waits
/// this many milliseconds first), `forget` (every phone that logged in with the password) and `appointments`
/// (how many there are) are for the computer of that port, as are those about files: `file` answers how the
/// newest `fromPhone` or `toPhone` file stands, as JSON (`null`: none yet);
/// `offer` sends the phone the file at the path that follows; `save` saves the asked file as that path; `end` declines
/// or stops the newest `fromPhone` or `toPhone` file; `nofiles` takes `mobile.files` away. `offer` and `save` answer the
/// key of what went wrong, or nothing.
fn command(computers: &Mutex<Vec<Served>>, line: &str) -> String {
    let mut computers = computers.lock().unwrap();
    let mut words = line.split_whitespace();
    let name = words.next().unwrap_or_default();
    if name == "new" {
        let served = serve(u8::try_from(computers.len() + 1).unwrap());
        let port = served.bridge.port();
        computers.push(served);
        return port.to_string();
    }
    let port: u16 = words.next().and_then(|port| port.parse().ok()).expect("a port");
    let computer = computers.iter_mut().find(|computer| computer.bridge.port() == port).expect("a computer");
    let newest = |direction: &str| {
        let files = computer.host.files.lock().unwrap();
        if direction == "fromPhone" { files.0.clone() } else { files.1.clone() }
    };
    // A path may have spaces: the rest of the line.
    let path = || std::path::PathBuf::from(line.trim_end().splitn(3, ' ').nth(2).expect("a path"));
    let outcome = |result: Result<(), Message>| result.err().map(|message| message.key).unwrap_or_default();
    match name {
        "file" => return serde_json::to_string(&newest(words.next().expect("a direction"))).unwrap(),
        "offer" => return outcome(computer.bridge.phone().expect("a phone").offer_file(&path())),
        "save" => return outcome(computer.bridge.phone().expect("a phone").save_file(newest("fromPhone").expect("a file").id, path())),
        "end" => {
            let file = newest(words.next().expect("a direction")).expect("a file");
            computer.bridge.phone().expect("a phone").end_file(file.direction, file.id);
        }
        "nofiles" => computer.host.files_allowed.store(false, Ordering::SeqCst),
        "code" => return computer.host.code.lock().unwrap().clone().unwrap_or_default(),
        "cancel" => computer.bridge.cancel_qr(),
        "lock" => {
            computer.locked = true;
            computer.bridge.apply(None);
        }
        "unlock" => {
            computer.locked = false;
            computer.bridge.apply(Some(computer.user.clone()));
        }
        "role" => computer.host.mobile_allowed.store(false, Ordering::SeqCst),
        "slow" => computer.host.slow_ms.store(words.next().and_then(|ms| ms.parse().ok()).expect("milliseconds"), Ordering::SeqCst),
        "forget" => computer.host.clinic.forget_phones(),
        "appointments" => return computer.host.clinic.appointments().to_string(),
        _ => panic!("unknown command"),
    }
    String::new()
}

/// One command and its answer, a line each, per link.
fn control(port: u16, computers: Arc<Mutex<Vec<Served>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
    thread::spawn(move || {
        for mut link in listener.incoming().flatten() {
            let mut line = String::new();
            io::BufReader::new(&link).read_line(&mut line).unwrap();
            writeln!(link, "{}", command(&computers, &line)).unwrap();
        }
    });
}

#[test]
#[ignore = "serves the phone app until its time is over"]
fn serve_a_phone() {
    let number = |name: &str| std::env::var(name).ok().and_then(|value| value.parse::<u64>().ok());
    let served = serve(1);
    let port = served.bridge.port();
    if let Some(own) = number("DENTAL_PHONE_TEST_PORT") {
        forward(u16::try_from(own).unwrap(), port);
    }
    let computers = Arc::new(Mutex::new(vec![served]));
    if let Some(port) = number("DENTAL_PHONE_TEST_CONTROL") {
        control(u16::try_from(port).unwrap(), Arc::clone(&computers));
    }
    println!("phone test host: port {port}, process {}", std::process::id());
    let seconds = number("DENTAL_PHONE_TEST_MINUTES").unwrap_or(10) * 60;
    for _ in 0..seconds {
        thread::sleep(Duration::from_secs(1));
        for computer in computers.lock().unwrap().iter().filter(|computer| !computer.locked) {
            let mobile_allowed = computer.host.mobile_allowed.load(Ordering::SeqCst);
            computer.bridge.apply(Some(phone_bridge::Wanted { mobile_allowed, ..computer.user.clone() }));
        }
    }
}
