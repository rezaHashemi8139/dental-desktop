//! Whether this clinic may use the assistant, and the clinic owner's switch for it
//! (dental-server AssistantService: GetAssistantAccess, SetClinicAiEnabled).
//!
//! The switch is a condition of the server's own; nothing here grants or widens a permission of
//! this computer (roles.rs). Turning it on needs the disclosure text the server gives, shown to
//! the owner unchanged. Voice has a switch of its own (`set_voice`), which `set_enabled` never touches.

use serde::{Deserialize, Serialize};

use crate::api::ApiError;
use crate::assistant::reason_key;
use crate::assistant_photo::MAX_PHOTOS;
use crate::auth::{server_error, Context};
use crate::message::Message;
use crate::proto;

/// The error for anyone else than the clinic owner.
pub const OWNER_ONLY: &str = "assistant.errors.ownerOnly";
const DISCLOSURE_OUTDATED: &str = "ai_disclosure_outdated";

fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Network(_) => Message::new("auth.errors.serverUnreachable"),
        ApiError::Server { reason, .. } if reason == "not_clinic_owner" => Message::new(OWNER_ONLY),
        ApiError::Server { reason, .. } if reason.starts_with("ai_") => Message::new(reason_key(&reason)),
        ApiError::Server { code, reason } => server_error(&code, &reason),
    }
}

/// What the owner must read before turning the assistant on, in the server's own words.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disclosure {
    pub version: u32,
    pub text: String,
    /// The language of `text`; not the one asked for if the server has no text in that.
    pub language: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantAccess {
    pub available: bool,
    /// A locale key: why not, if it is not available.
    pub reason: Option<String>,
    /// The owner's switch for this clinic; on and still not available if something else is missing.
    pub clinic_enabled: bool,
    /// Recordings can be sent now: the assistant is available and the owner switched voice on too.
    pub voice: bool,
    /// The owner's switch for voice.
    pub voice_enabled: bool,
    /// Voice can be switched on: the text covers it and the server takes recordings.
    pub voice_offered: bool,
    /// How many photos a message may have now. 0: none, as long as the owner has not accepted a text
    /// that covers photos.
    pub max_photos: u32,
    /// The owner's prepaid balance in whole rials, which can be below 0; 0 for anyone else.
    pub balance_rials: i64,
    /// For the owner only.
    pub disclosure: Option<Disclosure>,
}

impl From<proto::GetAssistantAccessResponse> for AssistantAccess {
    fn from(access: proto::GetAssistantAccessResponse) -> Self {
        let has_disclosure = access.disclosure_version > 0 && !access.disclosure_text.is_empty();
        let voice_offered = access.max_audio_files > 0;
        Self {
            available: access.available,
            reason: (!access.available).then(|| reason_key(&access.reason)),
            clinic_enabled: access.clinic_enabled,
            voice: access.available && access.voice_enabled && voice_offered,
            voice_enabled: access.voice_enabled,
            voice_offered,
            max_photos: if access.available { access.max_images.min(MAX_PHOTOS as u32) } else { 0 },
            balance_rials: access.balance_rials,
            disclosure: has_disclosure.then_some(Disclosure {
                version: access.disclosure_version,
                text: access.disclosure_text,
                language: access.disclosure_language,
            }),
        }
    }
}

/// `language`: the interface language, for the disclosure.
pub async fn get(ctx: &Context, token: &str, language: &str) -> Result<AssistantAccess, Message> {
    let request = proto::GetAssistantAccessRequest { language: language.to_owned() };
    Ok(ctx.api.get_assistant_access(token, &request).await.map_err(api_error)?.into())
}

/// The disclosure the owner read and accepted, as `Disclosure` gave it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcceptedDisclosure {
    pub version: u32,
    pub language: String,
}

/// Turns the assistant on or off for the session's clinic; the server refuses anyone but its owner,
/// and an outdated disclosure. Returns whether it is on now.
pub async fn set_enabled(
    ctx: &Context,
    token: &str,
    enabled: bool,
    disclosure: Option<AcceptedDisclosure>,
) -> Result<bool, Message> {
    let (disclosure_version, disclosure_language) = match disclosure.filter(|_| enabled) {
        Some(accepted) => (accepted.version, accepted.language),
        None if enabled => return Err(Message::new(reason_key(DISCLOSURE_OUTDATED))),
        None => (0, String::new()),
    };
    let request = proto::SetClinicAiEnabledRequest { enabled, disclosure_version, voice_enabled: None, disclosure_language };
    Ok(ctx.api.set_clinic_ai_enabled(token, &request).await.map_err(api_error)?.enabled)
}

/// Turns voice on or off, if the assistant is on: the same call would turn that on too, so the server
/// is asked first. Returns whether voice is on now.
pub async fn set_voice(ctx: &Context, token: &str, enabled: bool, disclosure: AcceptedDisclosure) -> Result<bool, Message> {
    if !get(ctx, token, &disclosure.language).await?.clinic_enabled {
        return Err(Message::new(reason_key("ai_clinic_not_enabled")));
    }
    let request = proto::SetClinicAiEnabledRequest {
        enabled: true,
        disclosure_version: disclosure.version,
        voice_enabled: Some(enabled),
        disclosure_language: disclosure.language,
    };
    Ok(ctx.api.set_clinic_ai_enabled(token, &request).await.map_err(api_error)?.voice_enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_server::loopback::{Answer, Loopback};
    use prost::Message as _;

    fn context(fake: &Loopback) -> Context {
        Context::new(std::env::temp_dir().join("dental-assistant-access"), fake.api.clone())
    }

    fn set(ctx: &Context, enabled: bool, disclosure: Option<AcceptedDisclosure>) -> Result<bool, String> {
        tauri::async_runtime::block_on(set_enabled(ctx, "token", enabled, disclosure)).map_err(|e| e.key)
    }

    #[test]
    fn says_why_it_is_off_and_gives_the_owner_the_exact_text() {
        let text = "متن آزمایشی.\n  دو سطر";
        let owner = proto::GetAssistantAccessResponse {
            reason: "ai_clinic_not_enabled".into(),
            disclosure_version: 3,
            disclosure_text: text.into(),
            disclosure_language: "fa".into(),
            balance_rials: -1_500,
            ..Default::default()
        };
        let staff = proto::GetAssistantAccessResponse { available: true, clinic_enabled: true, ..Default::default() };
        let fake = Loopback::new(vec![Answer::Message(owner.encode_to_vec()), Answer::Message(staff.encode_to_vec())]);
        let ctx = context(&fake);

        let access = tauri::async_runtime::block_on(get(&ctx, "token", "de")).unwrap();
        assert_eq!(access.reason.as_deref(), Some("assistant.reasons.ai_clinic_not_enabled"));
        assert_eq!(access.balance_rials, -1_500);
        assert_eq!(access.disclosure, Some(Disclosure { version: 3, text: text.into(), language: "fa".into() }));
        let sent = proto::GetAssistantAccessRequest::decode(fake.received()[0].body.as_slice()).unwrap();
        assert_eq!(sent.language, "de");

        let access = tauri::async_runtime::block_on(get(&ctx, "token", "fa")).unwrap();
        let (voice, voice_enabled, voice_offered) = (false, false, false);
        assert_eq!(
            access,
            AssistantAccess {
                available: true,
                reason: None,
                clinic_enabled: true,
                voice,
                voice_enabled,
                voice_offered,
                max_photos: 0,
                balance_rials: 0,
                disclosure: None,
            }
        );
    }

    #[test]
    fn the_server_says_how_many_photos_a_message_may_have() {
        let allowed = |available, max_images| {
            AssistantAccess::from(proto::GetAssistantAccessResponse { available, max_images, ..Default::default() }).max_photos
        };
        assert_eq!((allowed(true, 3), allowed(true, 0), allowed(true, 9), allowed(false, 3)), (3, 0, 4, 0));
    }

    #[test]
    fn voice_needs_the_assistant_the_switch_and_a_server_that_takes_recordings() {
        let usable = |available, voice_enabled, max_audio_files| {
            AssistantAccess::from(proto::GetAssistantAccessResponse { available, voice_enabled, max_audio_files, ..Default::default() }).voice
        };
        assert!(usable(true, true, 1));
        assert!(!usable(false, true, 1) && !usable(true, false, 1) && !usable(true, true, 0));
    }

    #[test]
    fn switching_voice_never_turns_the_assistant_on() {
        let access = |clinic_enabled| Answer::Message(proto::GetAssistantAccessResponse { clinic_enabled, ..Default::default() }.encode_to_vec());
        let switched = Answer::Message(proto::SetClinicAiEnabledResponse { enabled: true, voice_enabled: true }.encode_to_vec());
        let fake = Loopback::new(vec![access(false), access(true), switched]);
        let ctx = context(&fake);
        let set = |enabled| {
            let accepted = AcceptedDisclosure { version: 2, language: "fa".into() };
            tauri::async_runtime::block_on(set_voice(&ctx, "token", enabled, accepted)).map_err(|e| e.key)
        };
        assert_eq!(set(false), Err("assistant.reasons.ai_clinic_not_enabled".into()));
        assert_eq!(fake.received().len(), 1, "only the question whether it is on");

        assert_eq!(set(true), Ok(true));
        let sent = proto::SetClinicAiEnabledRequest::decode(fake.received()[1].body.as_slice()).unwrap();
        assert_eq!((sent.enabled, sent.voice_enabled, sent.disclosure_version), (true, Some(true), 2));
    }

    #[test]
    fn turning_it_on_needs_the_disclosure() {
        let answer = |enabled| Answer::Message(proto::SetClinicAiEnabledResponse { enabled, voice_enabled: false }.encode_to_vec());
        let fake = Loopback::new(vec![answer(true), answer(false)]);
        let ctx = context(&fake);
        assert_eq!(set(&ctx, true, None), Err("assistant.reasons.ai_disclosure_outdated".into()));
        assert!(fake.received().is_empty(), "nothing was sent");

        assert_eq!(set(&ctx, true, Some(AcceptedDisclosure { version: 3, language: "fa".into() })), Ok(true));
        assert_eq!(set(&ctx, false, None), Ok(false));
        let sent: Vec<_> =
            fake.received().iter().map(|r| proto::SetClinicAiEnabledRequest::decode(r.body.as_slice()).unwrap()).collect();
        assert_eq!((sent[0].enabled, sent[0].disclosure_version, sent[0].disclosure_language.as_str()), (true, 3, "fa"));
        assert_eq!((sent[1].enabled, sent[1].disclosure_version), (false, 0));
        assert!(sent.iter().all(|request| request.voice_enabled.is_none()), "voice is never touched");
    }

    #[test]
    fn refusals_have_their_text() {
        let cases = [
            ("permission_denied", "not_clinic_owner", OWNER_ONLY),
            ("failed_precondition", DISCLOSURE_OUTDATED, "assistant.reasons.ai_disclosure_outdated"),
            ("unauthenticated", "unauthenticated", crate::auth::SESSION_REJECTED_ERROR),
        ];
        for (code, reason, key) in cases {
            let ctx = context(&Loopback::new(vec![Answer::Error(code, reason.into())]));
            assert_eq!(set(&ctx, false, None), Err(key.into()), "{reason}");
        }
    }
}
