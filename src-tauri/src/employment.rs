//! Employment at the clinic (dental-server MemberService: ListMembers with ended
//! members, ListEmployeeClinics, EndEmployment, EndMyEmployment, RestartEmployment,
//! ListEmploymentHistory).
//!
//! The server is the source of truth: it keeps every start and end for good, and
//! refuses an employee whose employment ended at login and on every call, on every
//! computer of the clinic, without affecting their other clinics. So all of this
//! needs the server. Ending and restarting someone's employment is for the clinic
//! owner (the server checks it too), at this clinic or at several of their own
//! clinics at once; any other employee may end their own, at this clinic only.

use serde::Serialize;

use crate::api::{Api, ApiError};
use crate::auth::SessionInfo;
use crate::message::Message;
use crate::{members, proto, roles};

/// Longest reason for ending an employment the server keeps (EndEmploymentRequest.reason).
const MAX_REASON_CHARS: usize = 500;
/// The server's reason when only the clinic owner may do it.
const NOT_CLINIC_OWNER: &str = "not_clinic_owner";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EmploymentStatus {
    Active,
    Ended,
}

/// A member of the clinic, current or former, as the employees page lists them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Employee {
    /// Server user id, 32 hex digits.
    pub user_id: String,
    /// Empty until the person signs up.
    pub username: String,
    pub full_name: String,
    pub is_owner: bool,
    /// May be picked as having performed a treatment.
    pub is_doctor: bool,
    /// Medical council code; empty when none is on file.
    pub medical_code: String,
    pub status: EmploymentStatus,
    /// When the current (or latest) employment period started, unix seconds.
    pub started_at: i64,
    /// When it ended, unix seconds; None while active.
    pub ended_at: Option<i64>,
}

/// One of the owner's clinics where an employee works or worked.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmployeeClinic {
    /// Server clinic id, 32 hex digits.
    pub clinic_id: String,
    pub name: String,
    /// The clinic this computer belongs to.
    pub current: bool,
    pub status: EmploymentStatus,
}

/// Who started or ended an employment period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActorType {
    ClinicOwner,
    Employee,
    ClinicMember,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
    #[serde(rename = "type")]
    pub kind: ActorType,
    /// Empty when the server names nobody (the system, or a deleted account).
    pub full_name: String,
}

/// One employment period, from a start to its end, if it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Period {
    pub started_at: i64,
    pub started_by: Actor,
    /// The owner started it again after an earlier period ended.
    pub restarted: bool,
    pub ended_at: Option<i64>,
    pub ended_by: Option<Actor>,
    /// Why it ended, as given; empty for none.
    pub reason: String,
}

/// Refuses unless the user's role may see the employees and their history.
pub fn check_view(user: &SessionInfo) -> Result<(), Message> {
    roles::require(user, roles::EMPLOYEES_VIEW)
}

/// Refuses unless the user may end and restart employment: their role allows it,
/// and they own the clinic (the server's rule, checked there too).
pub fn check_manage(user: &SessionInfo) -> Result<(), Message> {
    roles::require(user, roles::EMPLOYEES_EMPLOYMENT)?;
    if !user.is_owner {
        return Err(Message::new("employees.errors.ownerOnly"));
    }
    Ok(())
}

/// Refuses the clinic owner, who cannot leave their own clinic. Any other employee
/// may end their own employment, whatever their role: nobody can be kept from leaving.
pub fn check_leave(user: &SessionInfo) -> Result<(), Message> {
    if user.is_owner {
        return Err(Message::new("employees.self.errors.owner"));
    }
    Ok(())
}

fn seconds(timestamp: &Option<prost_types::Timestamp>) -> i64 {
    timestamp.as_ref().map_or(0, |t| t.seconds)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

fn api_error(error: ApiError) -> Message {
    match error {
        ApiError::Server { reason, .. } if reason == NOT_CLINIC_OWNER => Message::new("employees.errors.ownerOnly"),
        error => members::api_error(error),
    }
}

fn user_id_bytes(user_id: &str) -> Result<Vec<u8>, Message> {
    hex::decode(user_id.trim()).map_err(internal)
}

/// Clinic ids as sent by the frontend (32 hex digits each), as the server takes them.
fn clinic_id_bytes(clinic_ids: &[String]) -> Result<Vec<Vec<u8>>, Message> {
    clinic_ids.iter().map(|id| hex::decode(id.trim()).map_err(internal)).collect()
}

fn employment_status(value: i32) -> EmploymentStatus {
    match proto::EmploymentStatus::try_from(value) {
        Ok(proto::EmploymentStatus::Ended) => EmploymentStatus::Ended,
        _ => EmploymentStatus::Active,
    }
}

/// A reason as typed: trimmed, and no longer than the server keeps.
fn check_reason(reason: &str) -> Result<String, Message> {
    let reason = reason.trim();
    if reason.chars().count() > MAX_REASON_CHARS {
        return Err(Message::new("employees.errors.reasonTooLong").with("max", MAX_REASON_CHARS));
    }
    Ok(reason.to_owned())
}

fn employee(member: Option<proto::Member>) -> Result<Employee, Message> {
    let member = member.ok_or_else(|| internal("response without member"))?;
    let user = member.user.ok_or_else(|| internal("member without user"))?;
    let status = employment_status(member.employment_status);
    Ok(Employee {
        user_id: hex::encode(&user.id),
        username: user.username,
        full_name: user.full_name,
        is_owner: member.is_owner,
        is_doctor: member.is_doctor,
        medical_code: member.medical_code,
        status,
        started_at: seconds(&member.employment_started_at),
        ended_at: (status == EmploymentStatus::Ended).then(|| seconds(&member.employment_ended_at)),
    })
}

fn actor(event: &proto::EmploymentEvent) -> Actor {
    let kind = match proto::EmploymentActor::try_from(event.actor_type) {
        Ok(proto::EmploymentActor::ClinicOwner) => ActorType::ClinicOwner,
        Ok(proto::EmploymentActor::Employee) => ActorType::Employee,
        Ok(proto::EmploymentActor::ClinicMember) => ActorType::ClinicMember,
        _ => ActorType::System,
    };
    Actor { kind, full_name: event.actor.as_ref().map(|user| user.full_name.clone()).unwrap_or_default() }
}

/// The periods `events` (oldest first) make up, oldest first: each start opens one,
/// each end closes the open one.
fn periods(events: &[proto::EmploymentEvent]) -> Vec<Period> {
    let mut periods: Vec<Period> = Vec::new();
    for event in events {
        match proto::EmploymentEventType::try_from(event.r#type) {
            Ok(proto::EmploymentEventType::Started) => periods.push(Period {
                started_at: seconds(&event.occurred_at),
                started_by: actor(event),
                restarted: event.previous_status == proto::EmploymentStatus::Ended as i32,
                ended_at: None,
                ended_by: None,
                reason: String::new(),
            }),
            Ok(proto::EmploymentEventType::Ended) => {
                if let Some(open) = periods.last_mut().filter(|period| period.ended_at.is_none()) {
                    open.ended_at = Some(seconds(&event.occurred_at));
                    open.ended_by = Some(actor(event));
                    open.reason = event.reason.clone();
                }
            }
            _ => {}
        }
    }
    periods
}

/// Everyone who works or worked at the clinic, in the order they were added.
pub async fn list(api: &Api, token: &str) -> Result<Vec<Employee>, Message> {
    let response = api.list_members(token, true).await.map_err(api_error)?;
    response.members.into_iter().map(|member| employee(Some(member))).collect()
}

/// `user_id`'s employment periods at the clinic, oldest first.
pub async fn history(api: &Api, token: &str, user_id: &str) -> Result<Vec<Period>, Message> {
    let request = proto::ListEmploymentHistoryRequest { user_id: user_id_bytes(user_id)? };
    let response = api.list_employment_history(token, &request).await.map_err(api_error)?;
    Ok(periods(&response.events))
}

/// Ends `user_id`'s employment (the owner's session); returns them as the server now has them.
pub async fn end(api: &Api, token: &str, user_id: &str, clinic_ids: &[String], reason: &str) -> Result<Employee, Message> {
    let request = proto::EndEmploymentRequest {
        user_id: user_id_bytes(user_id)?,
        reason: check_reason(reason)?,
        clinic_ids: clinic_id_bytes(clinic_ids)?,
    };
    employee(api.end_employment(token, &request).await.map_err(api_error)?.member)
}

/// Starts a new employment period for `user_id` (the owner's session).
pub async fn restart(api: &Api, token: &str, user_id: &str, clinic_ids: &[String]) -> Result<Employee, Message> {
    let request =
        proto::RestartEmploymentRequest { user_id: user_id_bytes(user_id)?, clinic_ids: clinic_id_bytes(clinic_ids)? };
    employee(api.restart_employment(token, &request).await.map_err(api_error)?.member)
}

/// The owner's clinics where `user_id` works or worked, this one first: where their
/// employment can be ended or restarted at once (`end`, `restart`).
pub async fn clinics(api: &Api, token: &str, user_id: &str) -> Result<Vec<EmployeeClinic>, Message> {
    let request = proto::ListEmployeeClinicsRequest { user_id: user_id_bytes(user_id)? };
    let response = api.list_employee_clinics(token, &request).await.map_err(api_error)?;
    Ok(response
        .clinics
        .into_iter()
        .map(|clinic| EmployeeClinic {
            clinic_id: hex::encode(&clinic.clinic_id),
            name: clinic.name,
            current: clinic.current,
            status: employment_status(clinic.employment_status),
        })
        .collect())
}

/// Ends the session user's own employment; the server ends their sessions here with it.
pub async fn end_mine(api: &Api, token: &str, reason: &str) -> Result<(), Message> {
    let request = proto::EndMyEmploymentRequest { reason: check_reason(reason)? };
    api.end_my_employment(token, &request).await.map_err(api_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Option<prost_types::Timestamp> {
        Some(prost_types::Timestamp { seconds, nanos: 0 })
    }

    fn event(
        kind: proto::EmploymentEventType,
        time: i64,
        actor_type: proto::EmploymentActor,
        previous: proto::EmploymentStatus,
        reason: &str,
    ) -> proto::EmploymentEvent {
        proto::EmploymentEvent {
            r#type: kind as i32,
            occurred_at: at(time),
            actor: Some(proto::User { full_name: format!("actor {time}"), ..Default::default() }),
            actor_type: actor_type as i32,
            previous_status: previous as i32,
            reason: reason.into(),
            ..Default::default()
        }
    }

    #[test]
    fn periods_follow_starts_and_ends() {
        use proto::EmploymentActor::{ClinicMember, ClinicOwner, Employee as Themself};
        use proto::EmploymentEventType::{Ended, Started};
        use proto::EmploymentStatus::{Active, Ended as WasEnded, Unspecified};
        let events = [
            event(Started, 10, ClinicMember, Unspecified, ""),
            event(Ended, 20, ClinicOwner, Active, "moved away"),
            event(Started, 30, ClinicOwner, WasEnded, ""),
            event(Ended, 40, Themself, Active, ""),
            event(Started, 50, ClinicOwner, WasEnded, ""),
        ];
        let periods = periods(&events);
        assert_eq!(periods.len(), 3);
        assert_eq!((periods[0].started_at, periods[0].ended_at), (10, Some(20)));
        assert!(!periods[0].restarted);
        assert_eq!(periods[0].started_by, Actor { kind: ActorType::ClinicMember, full_name: "actor 10".into() });
        assert_eq!(periods[0].ended_by.as_ref().unwrap().kind, ActorType::ClinicOwner);
        assert_eq!(periods[0].reason, "moved away");
        assert!(periods[1].restarted);
        assert_eq!(periods[1].ended_by.as_ref().unwrap().kind, ActorType::Employee);
        assert_eq!((periods[2].ended_at, periods[2].ended_by.as_ref()), (None, None));
    }

    #[test]
    fn an_end_without_a_start_is_ignored() {
        let end = event(
            proto::EmploymentEventType::Ended,
            5,
            proto::EmploymentActor::ClinicOwner,
            proto::EmploymentStatus::Active,
            "",
        );
        assert!(periods(&[end]).is_empty());
    }

    #[test]
    fn ended_members_keep_their_end_date() {
        let member = proto::Member {
            user: Some(proto::User { id: vec![1; 16], full_name: "Sara".into(), ..Default::default() }),
            employment_status: proto::EmploymentStatus::Ended as i32,
            employment_started_at: at(100),
            employment_ended_at: at(200),
            ..Default::default()
        };
        let ended = employee(Some(member.clone())).unwrap();
        assert_eq!((ended.status, ended.started_at, ended.ended_at), (EmploymentStatus::Ended, 100, Some(200)));

        let active = proto::Member { employment_status: proto::EmploymentStatus::Active as i32, ..member };
        assert_eq!(employee(Some(active)).unwrap().ended_at, None);
    }

    fn session(permissions: &[&str], is_owner: bool) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([1u8; 16]),
            username: String::new(),
            full_name: String::new(),
            role: String::new(),
            permissions: permissions.iter().map(|p| p.to_string()).collect(),
            is_admin: is_owner,
            is_owner,
            online: true,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    #[test]
    fn viewing_needs_the_permission() {
        assert_eq!(check_view(&session(&[], true)).unwrap_err().key, "roles.errors.denied");
        check_view(&session(&[roles::EMPLOYEES_VIEW], false)).unwrap();
    }

    /// Ending and restarting need the permission and the clinic owner: an admin
    /// who is not the owner is refused even with the permission.
    #[test]
    fn managing_needs_the_permission_and_the_owner() {
        let manage = [roles::EMPLOYEES_VIEW, roles::EMPLOYEES_EMPLOYMENT];
        assert_eq!(check_manage(&session(&[roles::EMPLOYEES_VIEW], true)).unwrap_err().key, "roles.errors.denied");
        assert_eq!(check_manage(&session(&manage, false)).unwrap_err().key, "employees.errors.ownerOnly");
        check_manage(&session(&manage, true)).unwrap();
    }

    #[test]
    fn everyone_but_the_owner_may_leave() {
        check_leave(&session(&[], false)).unwrap();
        assert_eq!(check_leave(&session(&roles::all().iter().map(String::as_str).collect::<Vec<_>>(), true)).unwrap_err().key, "employees.self.errors.owner");
    }

    #[test]
    fn reasons_are_trimmed_and_limited() {
        assert_eq!(check_reason("  moved away ").unwrap(), "moved away");
        assert_eq!(check_reason(&"x".repeat(501)).unwrap_err().key, "employees.errors.reasonTooLong");
    }
}
