//! The logged-in user's own account (dental-server AuthService.GetProfile and
//! UpdateProfile): the full name, mobile number, email, birth date and whether the
//! user is a doctor can be changed; the username and identification code cannot.
//! Needs the server; works with a full online session and with a restricted one
//! (`auth::BillingSession`).

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::api::ApiError;
use crate::auth::{server_error, Context};
use crate::message::Message;
use crate::{members, patients, proto};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub username: String,
    pub full_name: String,
    /// The identification code (person.rs); empty if the account has none.
    pub identity: String,
    pub phone: String,
    /// Empty when none was given.
    pub email: String,
    /// Gregorian "YYYY-MM-DD"; empty when none was given.
    pub birth_date: String,
    pub is_doctor: bool,
    /// Medical council code; empty when none is on file. Once on file, only the
    /// server's administrators can change it.
    pub medical_code: String,
}

impl Profile {
    fn from_proto(profile: Option<proto::Profile>) -> Result<Self, Message> {
        let profile = profile.ok_or_else(|| Message::error("errors.unknown", "profile response without profile"))?;
        let user = profile.user.unwrap_or_default();
        Ok(Self {
            username: user.username,
            full_name: user.full_name,
            identity: profile.identity.map(|identity| identity.number).unwrap_or_default(),
            phone: profile.phone,
            email: profile.email,
            birth_date: profile.birth_date,
            is_doctor: profile.is_doctor,
            medical_code: profile.medical_code,
        })
    }
}

/// What can be changed, as typed in the profile form (src/auth/session.ts).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileInput {
    pub full_name: String,
    pub phone: String,
    /// Optional: empty removes the email on file.
    pub email: String,
    /// Optional, Gregorian "YYYY-MM-DD": empty removes the birth date on file.
    pub birth_date: String,
    pub is_doctor: bool,
    /// Saved only when none is on file; a doctor needs one there or here (the server checks).
    pub medical_code: String,
}

fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Network(_) => Message::new("auth.errors.serverUnreachable"),
        ApiError::Server { code, reason } => server_error(&code, &reason),
    }
}

pub async fn get(ctx: &Context, token: &str) -> Result<Profile, Message> {
    let response = ctx.api.get_profile(token).await.map_err(api_error)?;
    Profile::from_proto(response.profile)
}

pub async fn update(ctx: &Context, token: &str, input: &ProfileInput) -> Result<Profile, Message> {
    let request = proto::UpdateProfileRequest {
        full_name: input.full_name.trim().to_owned(),
        phone: input.phone.trim().to_owned(),
        email: input.email.trim().to_owned(),
        birth_date: Some(patients::check_date(&input.birth_date)?),
        is_doctor: Some(input.is_doctor),
        medical_code: members::medical_code(&input.medical_code),
    };
    let response = ctx.api.update_profile(token, &request).await.map_err(api_error)?;
    Profile::from_proto(response.profile)
}

/// Keeps the local list of users (localdb.rs) in step with a changed full name, birth
/// date and doctor flag; the next login would write them anyway.
pub fn record_profile(db: &Connection, user_id: &str, profile: &Profile) -> rusqlite::Result<()> {
    let Ok(id) = hex::decode(user_id) else {
        return Ok(());
    };
    db.execute(
        "UPDATE users SET full_name = ?2, birth_date = ?3, is_doctor = ?4 WHERE id = ?1",
        params![id, profile.full_name, profile.birth_date, profile.is_doctor],
    )?;
    Ok(())
}
