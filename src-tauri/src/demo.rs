//! Demo mode: trying the app with an invented clinic, before or without an account. While it is on, no call reaches
//! the server (`Api::in_demo`) and nothing of this computer's own clinic is read or changed: the demo's database is in
//! memory only, filled anew each time (demo_sample.rs), and gone when demo mode or the app ends. Only a phone may
//! connect, with a certificate that says "demo" (phone_protocol::demo).

use std::sync::Mutex;

pub use phone_protocol::demo::{PASSWORD, USERNAME};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::auth::{Session, SessionInfo};
use crate::demo_sample::{self, Sample};
use crate::localdb::ROLE_MANAGER;
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::proto::PeerCertificate;
use crate::secure::KeyPair;
use crate::{clock, localdb, roles, secure};

/// Whether this build has demo mode: not if DENTAL_NO_DEMO is set when building (`pnpm build:no-demo`).
const AVAILABLE: bool = option_env!("DENTAL_NO_DEMO").is_none();
/// What would reach beyond the demo is refused with this.
pub const NOT_AVAILABLE: &str = "demo.errors.notAvailable";

const USER_ID: [u8; 16] = [0xde; 16];
const CLINIC_ID: [u8; 16] = [0xdc; 16];
const INSTALLATION_ID: [u8; 16] = [0xd1; 16];
/// Longer than any demo runs: only a session of the server's ends by itself.
const SESSION_SECS: i64 = 365 * 24 * 60 * 60;

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

#[derive(Serialize)]
pub struct DemoStatus {
    available: bool,
    active: bool,
    username: &'static str,
    password: &'static str,
}

impl DemoStatus {
    pub fn new(active: bool) -> Self {
        Self { available: AVAILABLE, active, username: USERNAME, password: PASSWORD }
    }
}

/// The demo's clinic.
struct Clinic {
    uri: String,
    account_name: String,
    /// Holds the database in memory between a logout and the next login.
    db: Connection,
}

#[derive(Default)]
pub struct Demo(Mutex<Option<Clinic>>);

impl Demo {
    /// Makes a new clinic from `sample`, with records around `now` (unix milliseconds).
    pub fn start(&self, sample: &Sample, now: i64) -> Result<(), Message> {
        if !AVAILABLE {
            return Err(Message::new(NOT_AVAILABLE));
        }
        let uri = format!("file:demo-{}?mode=memory&cache=shared", hex::encode(*secure::random_bytes::<16>()));
        let db = open(&uri)?;
        localdb::migrate(&db).map_err(internal)?;
        let account_name = sample.account_name.clone();
        localdb::record_login(&db, &USER_ID, USERNAME, &account_name, ROLE_MANAGER, now / 1000).map_err(internal)?;
        demo_sample::fill(&db, &session_info(&account_name, roles::all(), 0), sample, now)?;
        *self.0.lock().unwrap() = Some(Clinic { uri, account_name, db });
        Ok(())
    }

    pub fn end(&self) {
        *self.0.lock().unwrap() = None;
    }

    /// Opens the demo's clinic with its account.
    pub fn login(&self, username: &str, password: &str) -> Result<Session, Message> {
        let guard = self.0.lock().unwrap();
        let clinic = guard.as_ref().ok_or_else(|| Message::new(NOT_AVAILABLE))?;
        if !username.trim().eq_ignore_ascii_case(USERNAME) || password != PASSWORD {
            return Err(Message::new("auth.errors.invalidCredentials"));
        }
        let now = clock::now_unix();
        localdb::record_login(&clinic.db, &USER_ID, USERNAME, &clinic.account_name, ROLE_MANAGER, now).map_err(internal)?;
        let info = session_info(&clinic.account_name, roles::all(), now + SESSION_SECS);
        let peer = identity(&clinic.account_name, now).map_err(internal)?;
        Ok(Session::local(info, open(&clinic.uri)?, now, Some(peer)))
    }
}

fn open(uri: &str) -> Result<Connection, Message> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(uri, flags).map_err(internal)
}

fn session_info(full_name: &str, permissions: Vec<String>, offline_until: i64) -> SessionInfo {
    SessionInfo {
        user_id: hex::encode(USER_ID),
        username: USERNAME.into(),
        full_name: full_name.into(),
        role: ROLE_MANAGER.into(),
        permissions,
        is_admin: true,
        is_owner: false,
        online: false,
        offline_until,
        billing: None,
        locked: false,
    }
}

/// Who the demo account is to a phone.
fn identity(full_name: &str, now: i64) -> secure::Result<PeerIdentity> {
    let time = |seconds| Some(prost_types::Timestamp { seconds, nanos: 0 });
    let pair = KeyPair::generate();
    let signed = phone_protocol::demo::sign_certificate(&PeerCertificate {
        clinic_id: CLINIC_ID.to_vec(),
        installation_id: INSTALLATION_ID.to_vec(),
        user_id: USER_ID.to_vec(),
        full_name: full_name.into(),
        public_key: pair.public.to_vec(),
        issued_at: time(now),
        expires_at: time(now + SESSION_SECS),
        username: USERNAME.into(),
    });
    PeerIdentity::new(&phone_protocol::demo::signing_public_key(), &pair, signed, &INSTALLATION_ID, &USER_ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Api, ApiError};
    use crate::auth::{self, ConnectionMode, Context};
    use crate::connectivity::{ConnectivityState, ConnectivityStatus, NetworkLevel};
    use crate::{backup, login_lockout, patients, setup};

    fn started() -> Demo {
        let demo = Demo::default();
        demo.start(&demo_sample::tests::sample(), clock::now_millis()).unwrap();
        demo
    }

    fn patient_count(session: &Session) -> i64 {
        session.db.query_row("SELECT count(*) FROM patients", [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn only_the_demo_account_opens_it() {
        assert_eq!(Demo::default().login(USERNAME, PASSWORD).err().unwrap().key, NOT_AVAILABLE);
        let demo = started();
        for (username, password) in [(USERNAME, "wrong"), ("someone", PASSWORD)] {
            assert_eq!(demo.login(username, password).err().unwrap().key, "auth.errors.invalidCredentials");
        }
        let session = demo.login(" Demo ", PASSWORD).unwrap();
        assert_eq!(session.info.permissions, roles::all());
        assert!(!session.info.online && session.token().is_none() && session.reconnect_request().is_none());
        assert!(!session.access_left().is_zero());
    }

    #[test]
    fn changes_last_until_the_demo_ends() {
        let demo = started();
        let session = demo.login(USERNAME, PASSWORD).unwrap();
        let before = patient_count(&session);
        let input = patients::PatientInput {
            identity: "NEW001".into(),
            first_name: "New".into(),
            last_name: "Patient".into(),
            ..demo_sample::tests::blank_patient()
        };
        patients::save_patient(&session.db, None, &input, clock::now_millis()).unwrap();
        drop(session);
        assert_eq!(patient_count(&demo.login(USERNAME, PASSWORD).unwrap()), before + 1);

        demo.start(&demo_sample::tests::sample(), clock::now_millis()).unwrap();
        assert_eq!(patient_count(&demo.login(USERNAME, PASSWORD).unwrap()), before);
        demo.end();
        assert!(demo.login(USERNAME, PASSWORD).is_err());
    }

    #[test]
    fn a_cleared_demo_opens_again() {
        let demo = started();
        let session = demo.login(USERNAME, PASSWORD).unwrap();
        backup::clear(&session.db, &session.info).unwrap();
        drop(session);
        assert_eq!(patient_count(&demo.login(USERNAME, PASSWORD).unwrap()), 0);
    }

    /// No call leaves the computer from any clone, and this computer's own files play no part.
    #[test]
    fn it_reaches_neither_the_server_nor_the_clinic() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let api = Api::new(format!("http://{}", listener.local_addr().unwrap()));
        let ctx = Context::new(std::env::temp_dir().join("dental-demo-no-such-folder"), api.clone());
        assert!(setup::needed(&ctx));

        ctx.api.set_in_demo(true);
        tauri::async_runtime::block_on(async {
            assert!(matches!(api.health().await, Err(ApiError::Network(_))));
            assert!(matches!(api.speech_model().await, Err(ApiError::Network(_))));
        });
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);

        let online = ConnectivityStatus { state: ConnectivityState::Online, network: NetworkLevel::Internet, checked_at: 1 };
        assert!(auth::connection_mode(&ctx, &online) == ConnectionMode::Offline);
        assert!(!setup::needed(&ctx));
        let user = session_info("", roles::all(), 0);
        assert!(auth::verify_password(&ctx, &user, PASSWORD).is_ok());
        for _ in 0..20 {
            let wrong = auth::verify_password(&ctx, &user, "wrong");
            assert_eq!(login_lockout::record(&ctx, None, wrong).unwrap_err().key, auth::WRONG_PASSWORD);
        }
        assert_eq!(login_lockout::remaining(&ctx, None), 0);
    }

    /// Computers of real clinics, which know the server's key only, take no demo certificate.
    #[test]
    fn its_certificate_is_not_the_servers() {
        let peer = identity("Demo", 1_000).unwrap();
        assert_eq!(peer.certificate.username, USERNAME);
        let ctx = Context::new(std::env::temp_dir(), Api::new("http://127.0.0.1:9"));
        assert!(crate::peer_identity::open_certificate(&ctx.signing_public_key, &peer.signed).is_err());
    }
}
