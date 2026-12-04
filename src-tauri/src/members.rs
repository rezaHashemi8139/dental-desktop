//! Adding a user to the clinic (dental-server MemberService.FindUser, CreateUser
//! and AddMember). Only the new user's own details go to the server: their account
//! (name, identification code and optionally phone, email and birth date) and their
//! access to this clinic. Any clinic member may add one; a user added offline waits
//! in member_queue.rs and sync.rs sends them.
//!
//! The new account has no username or password: the person is not registered and
//! cannot log in. When they sign up (src/pages/register-form.tsx) with the same
//! identification code, the server gives that account their username, password and
//! the details they typed.
//!
//! Until then any clinic member whose role allows it may change all of that
//! account's details (MemberService.GetMemberProfile, UpdateMember); once registered,
//! they are the person's own (profile.rs), except the doctor flag, which the clinic
//! owner may set too (MemberService.SetMemberDoctor).

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::api::{self, Api, ApiError};
use crate::auth::{server_error, server_unavailable, Context, SessionInfo};
use crate::localdb::{self, MemberDetails};
use crate::member_queue::PendingMember;
use crate::message::Message;
use crate::{patients, person, proto, roles};

/// The server's reason when the account can already use this clinic.
const ALREADY_MEMBER: &str = "already_member";
/// The server's reason when no account has the identification code.
const USER_NOT_FOUND: &str = "user_not_found";
/// Refused when a doctor is given no medical council code (the server's rule too).
const MEDICAL_CODE_REQUIRED: &str = "members.medicalCode.errors.required";

/// A user's details, as typed in the form (src/lib/members.ts): a new user, or an
/// unregistered one's as stored and changed.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberInput {
    pub full_name: String,
    /// The identification code (person.rs).
    pub identity: String,
    /// Optional: empty for none.
    pub phone: String,
    /// Optional: empty for none.
    pub email: String,
    /// Gregorian "YYYY-MM-DD", or empty for none. When adding a user, used only if a
    /// new account is made, like `is_doctor`.
    pub birth_date: String,
    /// When adding a user, used only if a new account is made; an existing one keeps its own.
    #[serde(default)]
    pub is_doctor: bool,
    /// Medical council code, required for a doctor; empty for none. When adding a
    /// user, used only if a new account is made, like `is_doctor`.
    pub medical_code: String,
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

/// Refuses unless the user's role may edit colleagues who have not registered yet.
pub fn check_edit(user: &SessionInfo) -> Result<(), Message> {
    roles::require(user, roles::EMPLOYEES_EDIT)
}

/// Refuses unless the user may mark a registered colleague as a doctor or not: their
/// role may edit colleagues and they own the clinic (the server's rule, checked there too).
pub fn check_set_doctor(user: &SessionInfo) -> Result<(), Message> {
    check_edit(user)?;
    if !user.is_owner {
        return Err(Message::new("members.doctor.errors.ownerOnly"));
    }
    Ok(())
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
    })
}

/// A medical council code as typed, with Latin digits; the server checks its format.
pub fn medical_code(code: &str) -> String {
    person::latin_digits(code.trim())
}

/// The server request for `input`; checks the identification code, birth date and
/// that a doctor has a medical council code.
pub fn create_request(input: &MemberInput) -> Result<proto::CreateUserRequest, Message> {
    let medical_code = medical_code(&input.medical_code);
    if input.is_doctor && medical_code.is_empty() {
        return Err(Message::new(MEDICAL_CODE_REQUIRED));
    }
    Ok(proto::CreateUserRequest {
        identity: Some(person::to_proto(&input.identity)?),
        full_name: input.full_name.trim().to_owned(),
        phone: person::latin_digits(input.phone.trim()),
        email: input.email.trim().to_owned(),
        birth_date: patients::check_date(&input.birth_date)?,
        is_doctor: input.is_doctor,
        medical_code,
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
    })
}

/// Keeps a user just added on the server among this computer's users.
pub fn save(db: &Connection, member: &CreatedMember, now: i64) -> rusqlite::Result<()> {
    let user_id = hex::decode(&member.id).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    localdb::add_user(db, &user_id, &member.username, &member.full_name, member.is_doctor, now)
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

/// The details of a member who has not registered yet (`user_id`: 32 hex digits).
pub async fn profile(ctx: &Context, token: &str, user_id: &str) -> Result<MemberInput, Message> {
    let user_id = hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?;
    let response =
        ctx.api.get_member_profile(token, &proto::GetMemberProfileRequest { user_id }).await.map_err(api_error)?;
    let profile = response.profile.ok_or_else(|| Message::error("errors.unknown", "member profile response without profile"))?;
    Ok(MemberInput {
        full_name: profile.user.map(|user| user.full_name).unwrap_or_default(),
        identity: profile.identity.map(|identity| identity.number).unwrap_or_default(),
        phone: profile.phone,
        email: profile.email,
        birth_date: profile.birth_date,
        is_doctor: response.is_doctor,
        medical_code: response.medical_code,
    })
}

/// Changes every detail of a member who has not registered yet (`user_id`: 32 hex
/// digits); checks the identification code, birth date and medical council code.
/// Returns the member as stored.
pub async fn update(ctx: &Context, token: &str, user_id: &str, input: &MemberInput) -> Result<MemberDetails, Message> {
    let created = create_request(input)?;
    let request = proto::UpdateMemberRequest {
        user_id: hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?,
        identity: created.identity,
        full_name: created.full_name,
        phone: created.phone,
        email: created.email,
        birth_date: created.birth_date,
        is_doctor: created.is_doctor,
        medical_code: created.medical_code,
    };
    let response = ctx.api.update_member(token, &request).await.map_err(api_error)?;
    changed_member(response.member)
}

/// Marks a member's account as a doctor or not (`user_id`: 32 hex digits): only
/// doctors can be picked as having performed a treatment. `medical_code` is saved
/// when the account has none yet (a doctor needs one); otherwise send it empty.
/// Returns the member as stored.
pub async fn set_doctor(
    ctx: &Context,
    token: &str,
    user_id: &str,
    is_doctor: bool,
    medical_code: &str,
) -> Result<MemberDetails, Message> {
    let user_id = hex::decode(user_id).map_err(|e| Message::error("errors.unknown", e))?;
    let request = proto::SetMemberDoctorRequest { user_id, is_doctor, medical_code: self::medical_code(medical_code) };
    let response = ctx.api.set_member_doctor(token, &request).await.map_err(api_error)?;
    changed_member(response.member)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(permissions: &[&str], is_owner: bool) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: String::new(),
            full_name: String::new(),
            role: String::new(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
            is_admin: is_owner,
            is_owner,
            online: true,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    /// Editing colleagues needs `employees.edit`; their doctor flag also needs the owner.
    #[test]
    fn editing_needs_the_permission() {
        let viewer = session(&[roles::EMPLOYEES_VIEW], true);
        assert!(check_edit(&viewer).is_err());
        assert!(check_set_doctor(&viewer).is_err());

        let editor = session(&[roles::EMPLOYEES_VIEW, roles::EMPLOYEES_EDIT], false);
        assert!(check_edit(&editor).is_ok());
        assert_eq!(check_set_doctor(&editor).unwrap_err().key, "members.doctor.errors.ownerOnly");

        let owner = session(&[roles::EMPLOYEES_VIEW, roles::EMPLOYEES_EDIT], true);
        assert!(check_set_doctor(&owner).is_ok());
    }

    /// A doctor needs a medical council code; it is sent trimmed, with Latin digits.
    #[test]
    fn doctor_needs_a_medical_code() {
        let mut input = MemberInput {
            full_name: "Sara Ahmadi".into(),
            identity: "0499370899".into(),
            phone: String::new(),
            email: String::new(),
            birth_date: String::new(),
            is_doctor: true,
            medical_code: "  ".into(),
        };
        assert_eq!(create_request(&input).unwrap_err().key, MEDICAL_CODE_REQUIRED);

        input.medical_code = " MC-۷۰۰۰ ".into();
        assert_eq!(create_request(&input).unwrap().medical_code, "MC-7000");

        input.is_doctor = false;
        input.medical_code = String::new();
        assert!(create_request(&input).is_ok());
    }
}
