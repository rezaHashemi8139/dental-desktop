//! Adding a user to the clinic (dental-server MemberService.FindUser, CreateUser
//! and AddMember). Only the new user's own details go to the server: their account
//! (name, identification code, phone and email) and their access to this clinic.
//! Any clinic member may add one; a user added offline waits in member_queue.rs
//! and sync.rs sends them.
//!
//! The new account has no username or password, so nobody can log in with it. The
//! person signs up (src/pages/register-form.tsx) with the same identification code,
//! which gives the account their username, password and the details they typed.

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::api::{self, Api, ApiError};
use crate::auth::{server_error, server_unavailable, Context};
use crate::localdb::{self, MemberDetails};
use crate::member_queue::PendingMember;
use crate::message::Message;
use crate::{patients, person, proto};

/// The server's reason when the account can already use this clinic.
const ALREADY_MEMBER: &str = "already_member";
/// The server's reason when no account has the identification code.
const USER_NOT_FOUND: &str = "user_not_found";

/// A new user, as typed in the form (src/lib/members.ts).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberInput {
    pub full_name: String,
    /// The identification code (person.rs).
    pub identity: String,
    pub phone: String,
    /// Optional: empty for none.
    pub email: String,
    /// Used only when a new account is made; an existing one keeps its own.
    #[serde(default)]
    pub is_doctor: bool,
}

/// The user who now has access to the clinic.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedMember {
    /// Server user id, 32 hex digits.
    pub id: String,
    /// Empty until the person signs up: they cannot log in before that.
    pub username: String,
    pub full_name: String,
    /// False when the person already had an account (made by another clinic or
    /// themselves): it keeps its own details.
    pub created: bool,
    /// The account is a doctor: as asked for a new account, as it was for an existing one.
    pub is_doctor: bool,
    /// What the person needs to sign up for the account (e.g. "K7QM-3XPA"), given only
    /// once by the server: for a new account, or a new one for an account this user
    /// added and nobody has signed up for yet. Empty otherwise.
    pub claim_code: String,
}

/// What adding a user did (src/lib/members.ts).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum AddedMember {
    /// On the server: they can log in once they have signed up.
    Created(CreatedMember),
    /// Kept on this computer until the next sync (member_queue.rs): they cannot log in until then.
    Queued(PendingMember),
}

/// The account the server already has for an identification code.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundMember {
    /// Server user id, 32 hex digits.
    pub id: String,
    /// Empty until the person signs up.
    pub username: String,
    pub full_name: String,
    pub is_doctor: bool,
}

pub fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Network(_) => Message::new("auth.errors.serverUnreachable"),
        ApiError::Server { code, reason } => server_error(&code, &reason),
    }
}

/// The server refused the user for good (e.g. a taken username): sending them again
/// would fail the same way. Otherwise the server could not be asked now.
pub fn is_refusal(error: &ApiError) -> bool {
    match error {
        ApiError::Network(_) => false,
        ApiError::Server { code, reason } => {
            !server_unavailable(code) && reason != api::UNAUTHENTICATED && reason != api::UPDATE_REQUIRED
        }
    }
}

/// The account the server has for `identity`, if any.
pub async fn find(api: &Api, token: &str, identity: &str) -> Result<Option<FoundMember>, Message> {
    let request = proto::FindUserRequest { identity: Some(person::to_proto(identity)?) };
    let response = match api.find_user(token, &request).await {
        Ok(response) => response,
        Err(ApiError::Server { reason, .. }) if reason == USER_NOT_FOUND => return Ok(None),
        Err(e) => return Err(api_error(e)),
    };
    let user = response.user.ok_or_else(|| Message::error("errors.unknown", "find user response without user"))?;
    Ok(Some(FoundMember {
        id: hex::encode(&user.id),
        username: user.username,
        full_name: user.full_name,
        is_doctor: response.is_doctor,
    }))
}

/// Gives an account `find` returned (`user_id`: 32 hex digits) access to the session's clinic.
pub async fn add_found(api: &Api, token: &str, user_id: &str) -> Result<CreatedMember, Message> {
    let user_id = hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?;
    let response = api.add_member(token, &proto::AddMemberRequest { is_admin: false, user_id }).await.map_err(api_error)?;
    let member = response.member.ok_or_else(|| Message::error("errors.unknown", "add member response without member"))?;
    let user = member.user.ok_or_else(|| Message::error("errors.unknown", "add member response without user"))?;
    Ok(CreatedMember {
        id: hex::encode(&user.id),
        username: user.username,
        full_name: user.full_name,
        created: false,
        is_doctor: member.is_doctor,
        claim_code: String::new(),
    })
}

/// The server request for `input`; checks the identification code.
pub fn create_request(input: &MemberInput) -> Result<proto::CreateUserRequest, Message> {
    Ok(proto::CreateUserRequest {
        identity: Some(person::to_proto(&input.identity)?),
        full_name: input.full_name.trim().to_owned(),
        phone: person::latin_digits(input.phone.trim()),
        email: input.email.trim().to_owned(),
        is_doctor: input.is_doctor,
    })
}

/// Creates the account (or finds the person's existing one by identification code)
/// and gives it access to the session's clinic. An account that already has access
/// is not an error. Sending it again after a failure is safe.
pub async fn create(api: &Api, token: &str, request: &proto::CreateUserRequest) -> Result<CreatedMember, ApiError> {
    let response = api.create_user(token, request).await?;
    let user = response.user.ok_or_else(|| ApiError::Server {
        code: "internal".into(),
        reason: "create user response without user".into(),
    })?;

    let request = proto::AddMemberRequest { is_admin: false, user_id: user.id.clone() };
    match api.add_member(token, &request).await {
        Ok(_) => {}
        Err(ApiError::Server { reason, .. }) if reason == ALREADY_MEMBER => {}
        Err(e) => return Err(e),
    }
    Ok(CreatedMember {
        id: hex::encode(&user.id),
        username: user.username,
        full_name: user.full_name,
        created: response.created,
        is_doctor: response.is_doctor,
        claim_code: response.claim_code,
    })
}

/// Keeps a user just added on the server among this computer's users, with their claim code.
pub fn save(db: &Connection, member: &CreatedMember, now: i64) -> rusqlite::Result<()> {
    let user_id = hex::decode(&member.id).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    localdb::add_user(db, &user_id, &member.username, &member.full_name, member.is_doctor, &member.claim_code, now)
}

/// A member as the server lists them, as kept on the local users; None without an account.
pub fn details(member: &proto::Member) -> Option<MemberDetails> {
    let user = member.user.as_ref()?;
    Some(MemberDetails {
        user_id: user.id.clone(),
        username: user.username.clone(),
        full_name: user.full_name.clone(),
        birth_date: member.birth_date.clone(),
        is_doctor: member.is_doctor,
    })
}

fn changed_member(member: Option<proto::Member>) -> Result<MemberDetails, Message> {
    member.as_ref().and_then(details).ok_or_else(|| Message::error("errors.unknown", "response without member"))
}

/// Sets a member's birth date on their account (`user_id`: 32 hex digits), for
/// birthdays on the home calendar. Returns the member as stored.
pub async fn set_birth_date(ctx: &Context, token: &str, user_id: &str, birth_date: &str) -> Result<MemberDetails, Message> {
    let user_id = hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?;
    let request = proto::SetMemberBirthDateRequest { user_id, birth_date: patients::check_date(birth_date)? };
    let response = ctx.api.set_member_birth_date(token, &request).await.map_err(api_error)?;
    changed_member(response.member)
}

/// Marks a member's account as a doctor or not (`user_id`: 32 hex digits): only
/// doctors can be picked as having performed a treatment. Returns the member as stored.
pub async fn set_doctor(ctx: &Context, token: &str, user_id: &str, is_doctor: bool) -> Result<MemberDetails, Message> {
    let user_id = hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?;
    let request = proto::SetMemberDoctorRequest { user_id, is_doctor };
    let response = ctx.api.set_member_doctor(token, &request).await.map_err(api_error)?;
    changed_member(response.member)
}
