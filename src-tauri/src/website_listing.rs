//! The clinic owner's consent to show the clinic on the public website (dental-server
//! InstallationService: GetWebsiteListing, SetWebsiteListing). The server keeps it, with who
//! agreed and when; nothing of it is stored here. What becomes public is told to the owner before
//! they agree (`settings.website.consent` in the locale files).

use crate::api::ApiError;
use crate::auth::{server_error, Context};
use crate::message::Message;

/// The error for anyone else than the clinic owner.
pub const OWNER_ONLY: &str = "settings.website.errors.ownerOnly";
pub const NEEDS_SERVER: &str = "settings.website.errors.needsServer";

fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Network(_) => Message::new("auth.errors.serverUnreachable"),
        ApiError::Server { reason, .. } if reason == "not_clinic_owner" => Message::new(OWNER_ONLY),
        ApiError::Server { code, reason } => server_error(&code, &reason),
    }
}

/// Whether the owner has agreed to show the session's clinic.
pub async fn get(ctx: &Context, token: &str) -> Result<bool, Message> {
    Ok(ctx.api.get_website_listing(token).await.map_err(api_error)?.listed)
}

/// Records the owner's consent, or withdraws it.
pub async fn set(ctx: &Context, token: &str, listed: bool) -> Result<(), Message> {
    ctx.api.set_website_listing(token, listed).await.map_err(api_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant_server::loopback::{Answer, Loopback};
    use crate::proto;
    use prost::Message as _;

    fn context(fake: &Loopback) -> Context {
        Context::new(std::env::temp_dir().join("dental-website-listing"), fake.api.clone())
    }

    #[test]
    fn reads_and_changes_the_consent() {
        let listed = proto::GetWebsiteListingResponse { listed: true };
        let fake = Loopback::new(vec![Answer::Message(listed.encode_to_vec()), Answer::Message(vec![]), Answer::Message(vec![])]);
        let ctx = context(&fake);
        tauri::async_runtime::block_on(async {
            assert!(get(&ctx, "token").await.unwrap());
            set(&ctx, "token", false).await.unwrap();
            set(&ctx, "token", true).await.unwrap();
        });
        let sent: Vec<bool> = fake.received()[1..]
            .iter()
            .map(|request| proto::SetWebsiteListingRequest::decode(request.body.as_slice()).unwrap().listed)
            .collect();
        assert_eq!(sent, [false, true]);
    }

    #[test]
    fn a_refusal_names_the_owner() {
        let refused = ApiError::Server { code: "permission_denied".into(), reason: "not_clinic_owner".into() };
        assert_eq!(api_error(refused).key, OWNER_ONLY);
    }
}
