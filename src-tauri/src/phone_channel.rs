//! What the desktop app sends to a connected phone (mobile spec FR-6, FR-19, FR-22). The encrypted
//! connection itself, and what the phone sends, are shared with the phone app
//! (`crates/phone-protocol`, channel.rs).

use std::net::TcpStream;
use std::time::Instant;

use serde::Serialize;

#[cfg(test)]
pub use phone_protocol::channel::{phone, BRIDGE_VERSION};
pub use phone_protocol::channel::{AboutPhone, FromPhone, Incoming, ListedAt, Password, PhoneKey, Receiver, Request, ResumeSecret, Sender, HANDSHAKE_TIMEOUT};
use phone_protocol::files::OfferedFile;

use crate::assistant;
use crate::assistant_suggestions::Suggestion;
use crate::lan_channel::{self, Result};
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::phone_history::{Listed, Part};
use crate::speech_model::{Offer, SpeechStatus};

/// Runs the computer's side of the handshake (`phone_protocol::channel::accept`) as the logged-in,
/// unlocked colleague `me`, None when there is none.
pub fn accept(stream: TcpStream, me: Option<&PeerIdentity>, deadline: Instant) -> Result<(Sender, Receiver)> {
    phone_protocol::channel::accept(stream, me, deadline)
}

/// What this computer sends to the phone. No `Debug`: it carries names, texts and the resume secret.
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ToPhone {
    /// The first frame: the computer's Windows hostname (display only, FR-6) and whether the colleague's
    /// role has `mobile.use` (the QR list, FR-10).
    Welcome { computer: String, mobile_allowed: bool },
    /// The QR screen is showing on this computer (FR-11).
    QrShown,
    /// The request was refused; the link closes after it.
    Refused { message: Message },
    /// Connected to the colleague's session (FR-6, FR-19, FR-22). A `resumed` phone keeps its screen and
    /// the frames it missed follow; any other shows `conversation`, or nothing.
    Connected {
        full_name: String,
        computer: String,
        resume_secret: String,
        resumed: bool,
        /// The last numbered frame the phone has, or that `conversation` holds already.
        last_seq: u64,
        /// The last request taken from this phone (0: none), and the taken ones not ended yet: what the
        /// phone sent after it never arrived.
        last_request: u64,
        running: Vec<u64>,
        #[serde(flatten)]
        status: Status,
        conversation: Option<Conversation>,
        /// The offer from an earlier link that still waits for its answer.
        file_offer: Option<OfferedFile>,
        /// Only after a login with the password: the phone's key for QR codes (phone_keys.rs).
        phone_key: Option<String>,
        /// This computer answers `FromPhone::Suggestions`: earlier versions do not.
        suggestions: bool,
    },
    /// The conversation the phone shows from now on, in place of what it shows.
    Conversation(Conversation),
    /// Rows of the list, for request `request` (FR-32).
    Conversations { request: u64, items: Vec<Listed>, more: bool },
    /// Earlier messages of the conversation the phone shows, for request `request` (FR-33).
    Messages {
        request: u64,
        #[serde(flatten)]
        part: Part,
    },
    /// What an empty conversation suggests, for request `request`: the assistant's sentences replace the first ones.
    Suggestions { request: u64, items: Vec<Suggestion> },
    /// A thing the assistant screen shows as a turn goes on (assistant.rs).
    Assistant { conversation: String, event: PhoneEvent },
    /// What was said in the recording of request `request`, which its `Done` ends (FR-27).
    Transcript { request: u64, text: String },
    /// The turn or other work of request `request` ended, or waits for a card's button.
    Done { request: u64 },
    /// Request `request` was refused; the connection stays.
    Failed { request: u64, message: Message },
    /// Something of it changed, such as the internet or the server (AC-20); the connection stays.
    Connectivity(Status),
    /// So many bytes of the attachment or file of request `request` arrived: the phone may send its next piece.
    Received { request: u64, bytes: usize },
    /// The colleague chose where to save the file of request `request`: its pieces may come (phone_files.rs).
    FileAccepted { request: u64 },
    /// The colleague wants to send the phone a file.
    FileOffer(OfferedFile),
    /// This computer does not send file `file`, or not the rest of it.
    FileWithdrawn { file: u64, message: Message },
    /// The connection is over (FR-17); the phone clears its screen and shows the reason.
    Ended { message: Option<Message> },
    Pong,
}

/// `assistant::Event` as the phone gets it (`phone_cards::for_phone`).
#[derive(Clone, Serialize)]
#[serde(untagged)]
pub enum PhoneEvent {
    Same(assistant::Event),
    /// A payment card, its amounts as text.
    Payment(phone_protocol::to_phone::Event),
}

/// What the phone's screen needs to know of the session besides the conversation.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    /// The assistant cannot be reached from this computer (AC-20).
    pub offline: bool,
    /// The colleague has `patients.create`: the not-found card says where to register (FR-28).
    pub can_create_patients: bool,
    /// How many photos a message may have now (FR-25). 0: none, also while the owner has not accepted a text
    /// that covers photos.
    pub photos: usize,
    /// Whether the assistant takes recordings now.
    pub voice: bool,
    pub speech_model: SpeechModel,
}

/// `SpeechStatus` as the phone gets it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct SpeechModel {
    pub installed: bool,
    pub offer: Option<Offer>,
    pub downloading: Option<u64>,
}

impl From<SpeechStatus> for SpeechModel {
    fn from(status: SpeechStatus) -> Self {
        Self { installed: status.installed_version.is_some(), offer: status.offer, downloading: status.downloading }
    }
}

/// A frame a resuming phone may need again, with its number in the phone session, from 1.
#[derive(Serialize)]
pub struct Numbered<'a> {
    pub seq: u64,
    #[serde(flatten)]
    pub frame: &'a ToPhone,
}

/// A conversation as the phone receives it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub state: ConversationState,
    /// Its newest messages.
    #[serde(flatten)]
    pub part: Part,
    /// What the turns after them showed, as it is now (FR-29b).
    pub live: Vec<PhoneEvent>,
}

/// What the phone may do in a conversation (FR-33).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConversationState {
    Open,
    /// It takes no more messages (desktop FR-16).
    Ended,
    /// A turn runs or a card waits on this computer: read-only until it is sent again.
    Busy,
    /// It was deleted: the phone shows nothing of it any more.
    Gone,
}

/// The size of one conversation frame as JSON, at most: with the rest of `Connected` it fits one sealed frame.
const MAX_CONVERSATION_BYTES: usize = lan_channel::MAX_FRAME - 64 * 1024;
/// Earlier messages come in smaller parts.
pub const MAX_PART_BYTES: usize = 256 * 1024;

impl Conversation {
    /// A conversation nobody wrote in yet.
    pub fn empty(id: String) -> Self {
        Self { id, state: ConversationState::Open, part: Part { messages: Vec::new(), from: 1, more: false }, live: Vec::new() }
    }

    /// Conversation `id` with the newest messages that fit one frame, read by `part` (the messages before a
    /// number, within some bytes). `live`: the number of the first message of the live turns, and their
    /// events; if they alone are too large, the history stands in for them.
    pub fn newest<E>(
        id: String,
        state: ConversationState,
        live: Option<(i64, Vec<PhoneEvent>)>,
        part: impl FnOnce(i64, usize) -> std::result::Result<Part, E>,
    ) -> std::result::Result<Self, E> {
        let size = |events: &[PhoneEvent]| serde_json::to_vec(events).map_or(usize::MAX, |json| json.len());
        let (before, live) = live.filter(|(_, events)| size(events) <= MAX_CONVERSATION_BYTES / 2).unwrap_or((i64::MAX, Vec::new()));
        let part = part(before, MAX_CONVERSATION_BYTES - size(&live))?;
        Ok(Self { id, state, part, live })
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::phone::{connect, Answer};
    use super::*;
    use crate::lan_channel::tests::{identity, server_key, CLINIC};
    use crate::lan_channel::ChannelError;

    fn welcome() -> ToPhone {
        ToPhone::Welcome { computer: "DESKTOP-TEST".into(), mobile_allowed: true }
    }

    /// The computer's thread of a test link: joined, and its panic reported, when dropped.
    struct Side(Option<thread::JoinHandle<()>>);

    impl Drop for Side {
        fn drop(&mut self) {
            if let Some(side) = self.0.take() {
                if side.join().is_err() && !thread::panicking() {
                    panic!("the computer side failed");
                }
            }
        }
    }

    /// Runs `computer` on the accepted link of a loopback listener and a phone hello of `version`.
    fn link(me: Option<PeerIdentity>, version: u8, computer: impl FnOnce(Result<(Sender, Receiver)>) + Send + 'static) -> (Result<Answer>, Side) {
        let (_, public) = server_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let side = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            computer(accept(stream, me.as_ref(), Instant::now() + HANDSHAKE_TIMEOUT));
        });
        (connect(TcpStream::connect(address).unwrap(), &public, 1000, version, Instant::now() + HANDSHAKE_TIMEOUT), Side(Some(side)))
    }

    #[test]
    fn a_phone_connects_and_sees_the_signed_username() {
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, _side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            let login: FromPhone = receiver.receive(HANDSHAKE_TIMEOUT).unwrap();
            assert_eq!(login, FromPhone::Login { username: "user10".into(), password: "secret".into(), device: "Pixel".into(), key: None, phone: None });
            sender.send(&ToPhone::Pong).unwrap();
        });
        let Answer::Open { certificate, mut sender, mut receiver, welcome } = answer.unwrap() else { panic!("not open") };
        assert_eq!(certificate.username, "user10");
        assert_eq!((welcome.computer.as_str(), welcome.mobile_allowed), ("DESKTOP-TEST", true));
        sender.send(&FromPhone::Login { username: "user10".into(), password: "secret".into(), device: "Pixel".into(), key: None, phone: None }).unwrap();
        let pong: serde_json::Value = receiver.receive(HANDSHAKE_TIMEOUT).unwrap();
        assert_eq!(pong["type"], "pong");
    }

    #[test]
    fn nobody_logged_in_and_other_versions_are_told() {
        let (answer, _side) = link(None, BRIDGE_VERSION, |accepted| assert!(accepted.is_err()));
        assert!(matches!(answer.unwrap(), Answer::NoAccount));
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, _side) = link(Some(me), BRIDGE_VERSION + 1, |accepted| assert!(accepted.is_err()));
        assert!(matches!(answer.unwrap(), Answer::OtherVersion(BRIDGE_VERSION)));
    }

    /// AC-7, AC-62: a certificate not signed by the server, or expired, is refused by the phone;
    /// a copied certificate without its private key cannot finish the handshake.
    #[test]
    fn forged_expired_and_copied_certificates_are_refused() {
        let forger = ed25519_dalek::SigningKey::from_bytes(&[13; 32]);
        let forged = identity(&forger, CLINIC, 1, 10, 2000);
        assert!(link(Some(forged), BRIDGE_VERSION, |_| {}).0.is_err());

        let (server, _) = server_key();
        let expired = identity(&server, CLINIC, 1, 10, 999);
        assert!(link(Some(expired), BRIDGE_VERSION, |_| {}).0.is_err());

        let victim = identity(&server, CLINIC, 2, 20, 2000);
        let mut impostor = identity(&server, CLINIC, 3, 30, 2000);
        impostor.signed = victim.signed.clone();
        impostor.certificate = victim.certificate.clone();
        let (answer, _side) = link(Some(impostor), BRIDGE_VERSION, |accepted| {
            if let Ok((mut sender, _)) = accepted {
                let _ = sender.send(&welcome());
            }
        });
        assert!(answer.is_err(), "the phone cannot open the impostor's first frame");
    }

    /// AC-66: before login a frame over 4 KiB, or an unknown frame, breaks the link.
    #[test]
    fn large_or_unknown_frames_before_login_close_the_link() {
        let (server, _) = server_key();
        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            let large = receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT);
            assert!(matches!(large, Err(ChannelError::Refused("frame too large"))), "{large:?}");
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        let _ = sender.send(&FromPhone::Login { username: "x".repeat(5000), password: "".into(), device: String::new(), key: None, phone: None });
        drop(side);

        let me = identity(&server, CLINIC, 1, 10, 2000);
        let (answer, side) = link(Some(me), BRIDGE_VERSION, |accepted| {
            let (mut sender, mut receiver) = accepted.unwrap();
            sender.send(&welcome()).unwrap();
            assert!(receiver.receive::<FromPhone>(HANDSHAKE_TIMEOUT).is_err());
        });
        let Answer::Open { mut sender, .. } = answer.unwrap() else { panic!("not open") };
        sender.send(&serde_json::json!({ "type": "dropTables" })).unwrap();
        drop(side);
        assert!(!FromPhone::Send { text: String::new(), time_zone: String::new(), photos: Vec::new() }.is_pre_login());
        assert!(FromPhone::QrRequest { key: "00".into(), phone: None }.is_pre_login());
    }

    /// The wire form the phone's client is built from (dev-notes-phase-a.md, "Wire protocol").
    #[test]
    fn requests_and_numbered_frames_have_the_documented_form() {
        let request: Request = serde_json::from_str(r#"{"id":7,"type":"decide","token":"ab","confirm":true}"#).unwrap();
        assert_eq!(request, Request { id: 7, frame: FromPhone::Decide { token: "ab".into(), confirm: true, payment: None } });
        let ping: Request = serde_json::from_str(r#"{"type":"ping"}"#).unwrap();
        assert_eq!(ping, Request { id: 0, frame: FromPhone::Ping });
        assert!(serde_json::from_str::<Request>(r#"{"id":8,"type":"dropTables"}"#).is_err());
        let install: Request = serde_json::from_str(r#"{"id":9,"type":"installSpeechModel"}"#).unwrap();
        assert_eq!(install, Request { id: 9, frame: FromPhone::InstallSpeechModel });

        let login = r#"{"type":"login","username":"user10","password":"secret","device":"Pixel","key":null}"#;
        assert_eq!(
            serde_json::from_str::<FromPhone>(login).unwrap(),
            FromPhone::Login { username: "user10".into(), password: "secret".into(), device: "Pixel".into(), key: None, phone: None }
        );
        assert_eq!(serde_json::from_str::<FromPhone>(r#"{"type":"qrRequest","key":"0a"}"#).unwrap(), FromPhone::QrRequest { key: "0a".into(), phone: None });
        assert_eq!(
            serde_json::from_str::<FromPhone>(r#"{"type":"qrRequest","key":"0a","phone":{"id":null,"name":"","model":"Pixel 9"}}"#).unwrap(),
            FromPhone::QrRequest { key: "0a".into(), phone: Some(AboutPhone { model: "Pixel 9".into(), ..AboutPhone::default() }) }
        );

        let failed = ToPhone::Failed { request: 7, message: Message::new("assistant.errors.busy") };
        assert_eq!(
            serde_json::to_value(Numbered { seq: 3, frame: &failed }).unwrap(),
            serde_json::json!({ "seq": 3, "type": "failed", "request": 7, "message": { "key": "assistant.errors.busy" } })
        );
        let offer = Offer { version: "1.1.0".into(), size: 133_000_000 };
        let speech_model = SpeechStatus { installed_version: Some("1.0.0".into()), offer: Some(offer), downloading: Some(40) }.into();
        let connected = ToPhone::Connected {
            full_name: "User 10".into(),
            computer: "DESKTOP-TEST".into(),
            resume_secret: "00".into(),
            resumed: false,
            last_seq: 0,
            last_request: 0,
            running: Vec::new(),
            status: Status { offline: true, can_create_patients: false, photos: 3, voice: true, speech_model },
            conversation: None,
            file_offer: None,
            phone_key: None,
            suggestions: true,
        };
        assert_eq!(
            serde_json::to_value(&connected).unwrap(),
            serde_json::json!({
                "type": "connected", "fullName": "User 10", "computer": "DESKTOP-TEST", "resumeSecret": "00", "resumed": false,
                "lastSeq": 0, "lastRequest": 0, "running": [],
                "offline": true, "canCreatePatients": false, "photos": 3, "voice": true,
                "speechModel": { "installed": true, "offer": { "version": "1.1.0", "size": 133_000_000 }, "downloading": 40 },
                "conversation": null, "fileOffer": null,
                "phoneKey": null, "suggestions": true
            })
        );
        let shown = ToPhone::Assistant { conversation: "0a".into(), event: PhoneEvent::Same(assistant::Event::Working { tool: "create_appointment" }) };
        assert_eq!(
            serde_json::to_value(Numbered { seq: 4, frame: &shown }).unwrap(),
            serde_json::json!({
                "seq": 4, "type": "assistant", "conversation": "0a", "event": { "kind": "working", "tool": "create_appointment" }
            })
        );
    }

    /// SEC N-5: whatever is live, a connect always fits one frame.
    #[test]
    fn a_conversation_fits_one_frame() {
        let newest = |live| {
            let mut asked = (0, 0);
            let conversation = Conversation::newest("0a".into(), ConversationState::Open, live, |before, bytes| {
                asked = (before, bytes);
                Ok::<_, ()>(Part { messages: Vec::new(), from: before, more: false })
            });
            (conversation.unwrap(), asked)
        };
        let text = |chars: usize| vec![PhoneEvent::Same(assistant::Event::Text { text: "x".repeat(chars) })];
        let (shown, (before, bytes)) = newest(Some((7, text(1000))));
        assert_eq!((shown.live.len(), before), (1, 7));
        assert!(bytes < MAX_CONVERSATION_BYTES - 1000);
        let (shown, (before, _)) = newest(Some((7, text(MAX_CONVERSATION_BYTES))));
        assert_eq!((shown.live.len(), before), (0, i64::MAX), "from the history instead");
    }
}
