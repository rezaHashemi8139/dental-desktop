//! Roles and permissions of this computer's users. Kept in the local database only
//! (localdb::LOCAL_ONLY_TABLES): never sent to the server, and all of it works offline.
//!
//! Every user has one role (users.role): the built-in manager, who may do everything
//! and cannot be changed; the built-in staff role, given to every new user, which the
//! clinic may edit but not delete; or any role the clinic defines. A role is a set of
//! the permissions in `PERMISSIONS`. Commands check them here (`require`) whatever
//! the UI shows; the frontend only hides what the user may not do (src/lib/roles.ts).
//!
//! A new feature adds its permissions to `PERMISSIONS` and their labels to the locale
//! files (`roles.permissions.<key>`, grouped under `roles.groups.<group>`): the roles
//! page lists them by itself.
//!
//! Nobody grants more than they have: whoever manages roles can only create, edit,
//! delete or assign roles within their own permissions, never their own role, so the
//! manager role is given or taken only by a manager. The clinic owner gets it back at
//! every online login (auth.rs).

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::auth::SessionInfo;
use crate::localdb::{self, ROLE_MANAGER, ROLE_STAFF};
use crate::message::Message;
use crate::secure;

pub const PATIENTS_VIEW: &str = "patients.view";
pub const PATIENTS_CREATE: &str = "patients.create";
pub const PATIENTS_EDIT: &str = "patients.edit";
pub const PATIENTS_HISTORY: &str = "patients.history";
pub const PATIENTS_ALERTS: &str = "patients.alerts";
/// Seeing the 3D model of a patient's mouth and the state of each tooth (teeth.rs).
pub const PATIENTS_TEETH: &str = "patients.teeth";
pub const PATIENTS_TEETH_EDIT: &str = "patients.teethEdit";
pub const TREATMENTS_VIEW: &str = "treatments.view";
pub const TREATMENTS_CREATE: &str = "treatments.create";
pub const TREATMENTS_EDIT: &str = "treatments.edit";
pub const TREATMENTS_DELETE: &str = "treatments.delete";
pub const APPOINTMENTS_VIEW: &str = "appointments.view";
pub const APPOINTMENTS_CREATE: &str = "appointments.create";
pub const APPOINTMENTS_EDIT: &str = "appointments.edit";
pub const APPOINTMENTS_CANCEL: &str = "appointments.cancel";
pub const FINANCE_VIEW: &str = "finance.view";
pub const FINANCE_RECORD: &str = "finance.record";
pub const FINANCE_MANAGE_ALL: &str = "finance.manageAll";
pub const EXPENSES_VIEW: &str = "expenses.view";
pub const EXPENSES_RECORD: &str = "expenses.record";
pub const EXPENSES_MANAGE_ALL: &str = "expenses.manageAll";
/// Seeing only what the user was paid (colleague_payments.rs).
pub const COLLEAGUE_PAYMENTS_OWN: &str = "colleaguePayments.own";
pub const COLLEAGUE_PAYMENTS_VIEW_ALL: &str = "colleaguePayments.viewAll";
/// Recording, editing and deleting payments to any colleague.
pub const COLLEAGUE_PAYMENTS_RECORD: &str = "colleaguePayments.record";
pub const SUPPLIERS_VIEW: &str = "suppliers.view";
/// Creating, editing, adding found ones and removing suppliers. Their details are shared with other clinics.
pub const SUPPLIERS_MANAGE: &str = "suppliers.manage";
/// The financial summary: income, expenses, what patients owe, and the clinic's activity (reports.rs).
pub const REPORTS_VIEW: &str = "reports.view";
/// Each treatment of a period with its patient, fee and what was received for it (treatments_report.rs).
pub const REPORTS_TREATMENTS: &str = "reports.treatments";
pub const WORK_HOURS_OWN: &str = "workHours.own";
pub const WORK_HOURS_VIEW_ALL: &str = "workHours.viewAll";
pub const WORK_HOURS_MANAGE_ALL: &str = "workHours.manageAll";
/// Seeing which colleagues are online on the local network and messaging them (lan.rs, lan_chat.rs).
pub const MESSAGES_USE: &str = "messages.use";
/// Sending files to them (lan_chat.rs); `messages.use` is enough to receive files.
pub const MESSAGES_FILES: &str = "messages.files";
/// Opening the assistant «دندان هوشمند» (assistant.rs) and its history; also enough to undo
/// one's own assistant booking for a few minutes.
pub const AI_USE: &str = "ai.use";
pub const AI_PATIENTS_SEARCH: &str = "ai.patients.search";
pub const AI_APPOINTMENTS_VIEW: &str = "ai.appointments.view";
/// Booking through the assistant, after the colleague confirms a card.
pub const AI_APPOINTMENTS_CREATE: &str = "ai.appointments.create";
/// Booking through the assistant without a card when nothing is unclear (assistant_tools.rs).
pub const AI_APPOINTMENTS_AUTO_CREATE: &str = "ai.appointments.autoCreate";
pub const AI_APPOINTMENTS_EDIT: &str = "ai.appointments.edit";
pub const AI_APPOINTMENTS_CANCEL: &str = "ai.appointments.cancel";
/// Recording a patient's payment through the assistant, always after the colleague confirms a card.
pub const AI_PAYMENTS_RECORD: &str = "ai.payments.record";
/// Having the assistant open the "add colleague" form. It saves nothing: the form does.
pub const AI_EMPLOYEES_ADD: &str = "ai.employees.add";
/// Seeing the log of what the assistant did.
pub const AI_AUDIT: &str = "ai.audit";
/// Using the assistant from the phone app, connected to this computer (phone_bridge.rs). Off in
/// every template; only the manager has it until the owner ticks it (mobile spec).
pub const MOBILE_USE: &str = "mobile.use";
/// Sending files from this computer to the connected phone (phone_files.rs): they leave the clinic with it. Off in
/// every template like `mobile.use`, which is enough to receive files from the phone.
pub const MOBILE_FILES: &str = "mobile.files";
pub const EMPLOYEES_VIEW: &str = "employees.view";
/// Ending and restarting employment. The server also requires the clinic owner.
pub const EMPLOYEES_EMPLOYMENT: &str = "employees.employment";
pub const EMPLOYEES_ADD: &str = "employees.add";
pub const EMPLOYEES_EDIT: &str = "employees.edit";
pub const ROLES_MANAGE: &str = "employees.roles";
pub const SETTINGS_CLINIC: &str = "settings.clinic";
pub const DATABASE_BACKUP: &str = "database.backup";
pub const DATABASE_RESTORE: &str = "database.restore";
pub const DATABASE_CLEAR: &str = "database.clear";
/// Letting another computer of the clinic share this one's data over the local network (lan_share.rs).
pub const DATABASE_SHARE: &str = "database.share";
/// Seeing what was changed differently on two computers, financial data included, and choosing (lan_share.rs).
pub const DATABASE_CONFLICTS: &str = "database.conflicts";

/// One permission and the permissions it is no use without (e.g. recording a
/// payment needs seeing them): a role that has it has those too.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct PermissionInfo {
    pub key: &'static str,
    pub requires: &'static [&'static str],
    /// The app permission an assistant permission works with: checked together at run
    /// time, never granted by it (`requires` would grant it). Empty for the others.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<&'static str>,
}

const fn permission(key: &'static str, requires: &'static [&'static str]) -> PermissionInfo {
    PermissionInfo { key, requires, paired: None }
}

const fn ai_permission(key: &'static str, requires: &'static [&'static str], paired: Option<&'static str>) -> PermissionInfo {
    PermissionInfo { key, requires, paired }
}

/// Every permission, in the order the roles page shows them. A key is
/// "<group>.<action>"; the page groups them by the part before the dot.
pub const PERMISSIONS: &[PermissionInfo] = &[
    permission(PATIENTS_VIEW, &[]),
    permission(PATIENTS_CREATE, &[PATIENTS_VIEW]),
    permission(PATIENTS_EDIT, &[PATIENTS_VIEW]),
    permission(PATIENTS_ALERTS, &[PATIENTS_VIEW]),
    permission(PATIENTS_TEETH, &[PATIENTS_VIEW]),
    permission(PATIENTS_TEETH_EDIT, &[PATIENTS_TEETH]),
    permission(PATIENTS_HISTORY, &[PATIENTS_VIEW]),
    permission(TREATMENTS_VIEW, &[PATIENTS_VIEW]),
    permission(TREATMENTS_CREATE, &[TREATMENTS_VIEW]),
    permission(TREATMENTS_EDIT, &[TREATMENTS_VIEW]),
    permission(TREATMENTS_DELETE, &[TREATMENTS_VIEW]),
    permission(APPOINTMENTS_VIEW, &[PATIENTS_VIEW]),
    permission(APPOINTMENTS_CREATE, &[APPOINTMENTS_VIEW]),
    permission(APPOINTMENTS_EDIT, &[APPOINTMENTS_VIEW]),
    permission(APPOINTMENTS_CANCEL, &[APPOINTMENTS_VIEW]),
    permission(FINANCE_VIEW, &[TREATMENTS_VIEW]),
    permission(FINANCE_RECORD, &[FINANCE_VIEW]),
    permission(FINANCE_MANAGE_ALL, &[FINANCE_RECORD]),
    permission(EXPENSES_VIEW, &[]),
    permission(EXPENSES_RECORD, &[EXPENSES_VIEW]),
    permission(EXPENSES_MANAGE_ALL, &[EXPENSES_RECORD]),
    permission(COLLEAGUE_PAYMENTS_OWN, &[]),
    permission(COLLEAGUE_PAYMENTS_VIEW_ALL, &[]),
    permission(COLLEAGUE_PAYMENTS_RECORD, &[COLLEAGUE_PAYMENTS_VIEW_ALL]),
    permission(SUPPLIERS_VIEW, &[]),
    permission(SUPPLIERS_MANAGE, &[SUPPLIERS_VIEW]),
    permission(REPORTS_VIEW, &[]),
    permission(REPORTS_TREATMENTS, &[FINANCE_VIEW]),
    permission(WORK_HOURS_OWN, &[]),
    permission(WORK_HOURS_VIEW_ALL, &[]),
    permission(WORK_HOURS_MANAGE_ALL, &[WORK_HOURS_VIEW_ALL]),
    permission(MESSAGES_USE, &[]),
    permission(MESSAGES_FILES, &[MESSAGES_USE]),
    // The assistant's keys require only other assistant keys, never an app permission: ticking
    // one must not grant what the role cannot already do (SEC-F-022). Each tool needs its app
    // permission as well, re-read at run time (assistant_tools.rs).
    ai_permission(AI_USE, &[], None),
    ai_permission(AI_PATIENTS_SEARCH, &[AI_USE], Some(PATIENTS_VIEW)),
    ai_permission(AI_APPOINTMENTS_VIEW, &[AI_USE], Some(APPOINTMENTS_VIEW)),
    ai_permission(AI_APPOINTMENTS_CREATE, &[AI_USE, AI_PATIENTS_SEARCH, AI_APPOINTMENTS_VIEW], Some(APPOINTMENTS_CREATE)),
    ai_permission(AI_APPOINTMENTS_AUTO_CREATE, &[AI_USE, AI_APPOINTMENTS_CREATE], Some(APPOINTMENTS_CREATE)),
    ai_permission(AI_APPOINTMENTS_EDIT, &[AI_USE, AI_APPOINTMENTS_VIEW], Some(APPOINTMENTS_EDIT)),
    ai_permission(AI_APPOINTMENTS_CANCEL, &[AI_USE, AI_APPOINTMENTS_VIEW], Some(APPOINTMENTS_CANCEL)),
    ai_permission(AI_PAYMENTS_RECORD, &[AI_USE, AI_PATIENTS_SEARCH], Some(FINANCE_RECORD)),
    ai_permission(AI_EMPLOYEES_ADD, &[AI_USE], Some(EMPLOYEES_ADD)),
    ai_permission(AI_AUDIT, &[], None),
    permission(MOBILE_USE, &[AI_USE]),
    permission(MOBILE_FILES, &[MOBILE_USE]),
    permission(EMPLOYEES_VIEW, &[]),
    permission(EMPLOYEES_EMPLOYMENT, &[EMPLOYEES_VIEW]),
    permission(EMPLOYEES_ADD, &[]),
    permission(EMPLOYEES_EDIT, &[EMPLOYEES_VIEW]),
    permission(ROLES_MANAGE, &[]),
    permission(SETTINGS_CLINIC, &[]),
    permission(DATABASE_BACKUP, &[]),
    permission(DATABASE_RESTORE, &[]),
    permission(DATABASE_CLEAR, &[]),
    permission(DATABASE_SHARE, &[]),
    permission(DATABASE_CONFLICTS, &[]),
];

/// A ready-made set of permissions to start a role from: named and described by
/// `roles.templates.<key>` in the locale files. Nobody has to use one.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Template {
    pub key: &'static str,
    pub permissions: &'static [&'static str],
}

/// What the built-in staff role starts with: what every user but the manager could do
/// before roles existed.
const STAFF_PERMISSIONS: &[&str] = &[
    PATIENTS_VIEW,
    PATIENTS_CREATE,
    PATIENTS_EDIT,
    PATIENTS_ALERTS,
    PATIENTS_TEETH,
    PATIENTS_TEETH_EDIT,
    PATIENTS_HISTORY,
    TREATMENTS_VIEW,
    TREATMENTS_CREATE,
    TREATMENTS_EDIT,
    TREATMENTS_DELETE,
    APPOINTMENTS_VIEW,
    APPOINTMENTS_CREATE,
    APPOINTMENTS_EDIT,
    APPOINTMENTS_CANCEL,
    FINANCE_VIEW,
    FINANCE_RECORD,
    WORK_HOURS_OWN,
    WORK_HOURS_VIEW_ALL,
    MESSAGES_USE,
    MESSAGES_FILES,
    EMPLOYEES_VIEW,
    EMPLOYEES_ADD,
    EMPLOYEES_EDIT,
];

pub const TEMPLATES: &[Template] = &[
    Template {
        key: "doctor",
        permissions: &[
            PATIENTS_VIEW,
            PATIENTS_CREATE,
            PATIENTS_EDIT,
            PATIENTS_ALERTS,
            PATIENTS_TEETH,
            PATIENTS_TEETH_EDIT,
            PATIENTS_HISTORY,
            TREATMENTS_VIEW,
            TREATMENTS_CREATE,
            TREATMENTS_EDIT,
            TREATMENTS_DELETE,
            APPOINTMENTS_VIEW,
            APPOINTMENTS_CREATE,
            APPOINTMENTS_EDIT,
            APPOINTMENTS_CANCEL,
            FINANCE_VIEW,
            WORK_HOURS_OWN,
            MESSAGES_USE,
            MESSAGES_FILES,
        ],
    },
    Template {
        key: "assistant",
        permissions: &[
            PATIENTS_VIEW,
            PATIENTS_ALERTS,
            PATIENTS_TEETH,
            PATIENTS_TEETH_EDIT,
            TREATMENTS_VIEW,
            TREATMENTS_CREATE,
            APPOINTMENTS_VIEW,
            WORK_HOURS_OWN,
            MESSAGES_USE,
            MESSAGES_FILES,
        ],
    },
    Template {
        key: "receptionist",
        permissions: &[
            PATIENTS_VIEW,
            PATIENTS_CREATE,
            PATIENTS_EDIT,
            PATIENTS_TEETH,
            TREATMENTS_VIEW,
            TREATMENTS_CREATE,
            APPOINTMENTS_VIEW,
            APPOINTMENTS_CREATE,
            APPOINTMENTS_EDIT,
            APPOINTMENTS_CANCEL,
            FINANCE_VIEW,
            FINANCE_RECORD,
            WORK_HOURS_OWN,
            MESSAGES_USE,
            MESSAGES_FILES,
        ],
    },
    Template {
        key: "accountant",
        permissions: &[
            PATIENTS_VIEW,
            TREATMENTS_VIEW,
            FINANCE_VIEW,
            FINANCE_RECORD,
            FINANCE_MANAGE_ALL,
            EXPENSES_VIEW,
            EXPENSES_RECORD,
            EXPENSES_MANAGE_ALL,
            COLLEAGUE_PAYMENTS_VIEW_ALL,
            COLLEAGUE_PAYMENTS_RECORD,
            SUPPLIERS_VIEW,
            SUPPLIERS_MANAGE,
            REPORTS_VIEW,
            REPORTS_TREATMENTS,
            WORK_HOURS_OWN,
            WORK_HOURS_VIEW_ALL,
            MESSAGES_USE,
            MESSAGES_FILES,
        ],
    },
    Template { key: "staff", permissions: STAFF_PERMISSIONS },
];

/// The permissions and templates, for the roles page.
#[derive(Debug, Clone, Serialize)]
pub struct Catalog {
    pub permissions: &'static [PermissionInfo],
    pub templates: &'static [Template],
}

pub const CATALOG: Catalog = Catalog { permissions: PERMISSIONS, templates: TEMPLATES };

const MAX_NAME_CHARS: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 300;

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// Whether the logged-in user's role lets them do `permission`.
pub fn can(session: &SessionInfo, permission: &str) -> bool {
    session.permissions.iter().any(|p| p == permission)
}

/// Refuses unless the logged-in user's role lets them do `permission`.
pub fn require(session: &SessionInfo, permission: &str) -> Result<(), Message> {
    if can(session, permission) {
        Ok(())
    } else {
        Err(err("roles.errors.denied"))
    }
}

/// Whether the logged-in user has every one of `permissions`: only then may they
/// grant them, or manage someone who has them.
fn within(session: &SessionInfo, permissions: &[String]) -> bool {
    permissions.iter().all(|p| can(session, p))
}

/// Every permission: the manager's.
pub fn all() -> Vec<String> {
    PERMISSIONS.iter().map(|p| p.key.to_owned()).collect()
}

/// `permissions` that exist, with the ones each needs, in `PERMISSIONS` order.
fn with_requirements<S: AsRef<str>>(permissions: &[S]) -> Vec<String> {
    let mut chosen: Vec<&str> = permissions.iter().map(AsRef::as_ref).collect();
    // Requirements only point to earlier permissions, so one pass from the end adds them all.
    for info in PERMISSIONS.iter().rev() {
        if chosen.contains(&info.key) {
            chosen.extend(info.requires);
        }
    }
    PERMISSIONS.iter().filter(|info| chosen.contains(&info.key)).map(|info| info.key.to_owned()).collect()
}

/// A role as stored, sent to the frontend. The built-in roles have an empty name
/// and description until renamed: the frontend shows `roles.<id>` for them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    /// "manager", "staff", or 32 hex digits for a role the clinic made.
    pub id: String,
    pub name: String,
    pub description: String,
    /// In `PERMISSIONS` order.
    pub permissions: Vec<String>,
}

/// A role as typed in the role form (src/lib/roles.ts).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleInput {
    pub name: String,
    pub description: String,
    pub permissions: Vec<String>,
}

fn parse_permissions(json: &str) -> Vec<String> {
    // Unknown keys (from a newer version, or removed since) grant nothing.
    with_requirements(&serde_json::from_str::<Vec<String>>(json).unwrap_or_default())
}

/// The built-in manager role, which is not stored.
fn manager_role() -> Role {
    Role { id: ROLE_MANAGER.to_owned(), name: String::new(), description: String::new(), permissions: all() }
}

pub fn find(db: &Connection, id: &str) -> Result<Option<Role>, Message> {
    if id == ROLE_MANAGER {
        return Ok(Some(manager_role()));
    }
    db.query_row("SELECT name, description, permissions FROM roles WHERE id = ?1", [id], |row| {
        Ok(Role {
            id: id.to_owned(),
            name: row.get(0)?,
            description: row.get(1)?,
            permissions: parse_permissions(&row.get::<_, String>(2)?),
        })
    })
    .optional()
    .map_err(internal)
}

/// What `role` lets its users do; nothing for a role that no longer exists.
pub fn permissions_of(db: &Connection, role: &str) -> Result<Vec<String>, Message> {
    Ok(find(db, role)?.map(|role| role.permissions).unwrap_or_default())
}

/// Adds the built-in staff role, as it starts, unless it is here (localdb migration 21,
/// and after the data was replaced: `put_back`).
pub fn insert_staff_role(db: &Connection) -> rusqlite::Result<()> {
    let permissions = serde_json::to_string(STAFF_PERMISSIONS).expect("a list of strings is valid JSON");
    db.execute(
        "INSERT OR IGNORE INTO roles (id, name, permissions, created_at, updated_at) VALUES (?1, '', ?2, 0, 0)",
        params![ROLE_STAFF, permissions],
    )?;
    Ok(())
}

/// Adds `granted` (and what it requires) to the stored staff role, keeping what it
/// has: for a localdb migration when staff should get a new permission.
pub fn grant_staff(db: &Connection, granted: &str) -> rusqlite::Result<()> {
    let Some(stored) = db
        .query_row("SELECT permissions FROM roles WHERE id = ?1", [ROLE_STAFF], |row| row.get::<_, String>(0))
        .optional()?
    else {
        return Ok(());
    };
    let mut permissions = parse_permissions(&stored);
    permissions.push(granted.to_owned());
    let json = serde_json::to_string(&with_requirements(&permissions)).expect("a list of strings is valid JSON");
    db.execute("UPDATE roles SET permissions = ?2 WHERE id = ?1", params![ROLE_STAFF, json])?;
    Ok(())
}

/// After the data was replaced by a backup or cleared (backup.rs): puts back the
/// built-in staff role, and `kept` (the role of whoever did it, read before), if
/// the data has them no more.
pub fn put_back(db: &Connection, kept: Option<&Role>) -> rusqlite::Result<()> {
    insert_staff_role(db)?;
    let Some(role) = kept.filter(|role| role.id != ROLE_MANAGER) else {
        return Ok(());
    };
    let permissions = serde_json::to_string(&role.permissions).expect("a list of strings is valid JSON");
    db.execute(
        "INSERT OR IGNORE INTO roles (id, name, description, permissions, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 0, 0)",
        params![role.id, role.name, role.description, permissions],
    )?;
    Ok(())
}

/// Every role: the manager, staff, then the clinic's own by name.
pub fn list(db: &Connection, session: &SessionInfo) -> Result<Vec<Role>, Message> {
    require(session, ROLES_MANAGE)?;
    let mut statement = db
        .prepare("SELECT id, name, description, permissions FROM roles ORDER BY id != ?1, name")
        .map_err(internal)?;
    let stored = statement
        .query_map([ROLE_STAFF], |row| {
            Ok(Role {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                permissions: parse_permissions(&row.get::<_, String>(3)?),
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(internal)?;
    Ok(std::iter::once(manager_role()).chain(stored).collect())
}

/// A role the logged-in user may change or delete: not the manager's, not their own,
/// and no more than they have themselves.
fn changeable(db: &Connection, session: &SessionInfo, id: &str) -> Result<Role, Message> {
    if id == ROLE_MANAGER {
        return Err(err("roles.errors.managerFixed"));
    }
    if id == session.role {
        return Err(err("roles.errors.ownRole"));
    }
    let role = find(db, id)?.ok_or_else(|| err("roles.errors.notFound"))?;
    if !within(session, &role.permissions) {
        return Err(err("roles.errors.beyondOwn"));
    }
    Ok(role)
}

/// Creates a role (no `id`) or changes one. Its permissions get the ones they need.
pub fn save(db: &Connection, session: &SessionInfo, id: Option<&str>, input: &RoleInput, now: i64) -> Result<Role, Message> {
    require(session, ROLES_MANAGE)?;
    if let Some(id) = id {
        changeable(db, session, id)?;
    }
    let name = input.name.trim();
    if name.is_empty() {
        return Err(err("roles.errors.nameRequired"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(err("roles.errors.nameTooLong").with("max", MAX_NAME_CHARS));
    }
    let description = input.description.trim();
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(err("roles.errors.descriptionTooLong").with("max", MAX_DESCRIPTION_CHARS));
    }
    let permissions = with_requirements(&input.permissions);
    if !within(session, &permissions) {
        return Err(err("roles.errors.beyondOwn"));
    }
    let id = id.map(str::to_owned).unwrap_or_else(|| hex::encode(*secure::random_bytes::<16>()));
    let taken: bool = db
        .query_row("SELECT EXISTS (SELECT 1 FROM roles WHERE name = ?1 AND id != ?2)", params![name, id], |row| row.get(0))
        .map_err(internal)?;
    if taken {
        return Err(err("roles.errors.duplicateName"));
    }

    let stored = serde_json::to_string(&permissions).map_err(internal)?;
    db.execute(
        "INSERT INTO roles (id, name, description, permissions, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT (id) DO UPDATE SET name = ?2, description = ?3, permissions = ?4, updated_at = ?5",
        params![id, name, description, stored, now],
    )
    .map_err(internal)?;
    Ok(Role { id, name: name.to_owned(), description: description.to_owned(), permissions })
}

/// Deletes a role the clinic made, once nobody has it.
pub fn delete(db: &Connection, session: &SessionInfo, id: &str) -> Result<(), Message> {
    require(session, ROLES_MANAGE)?;
    if id == ROLE_STAFF {
        return Err(err("roles.errors.defaultRole"));
    }
    changeable(db, session, id)?;
    let users: i64 = db.query_row("SELECT count(*) FROM users WHERE role = ?1", [id], |row| row.get(0)).map_err(internal)?;
    if users > 0 {
        return Err(err("roles.errors.inUse").with("count", users));
    }
    db.execute("DELETE FROM roles WHERE id = ?1", [id]).map_err(internal)?;
    Ok(())
}

/// Gives `role` to the users `user_ids` (32 hex digits each): all or none. Not to
/// oneself, and only to users whose current role is no more than one's own.
pub fn assign(db: &Connection, session: &SessionInfo, user_ids: &[String], role: &str) -> Result<(), Message> {
    require(session, ROLES_MANAGE)?;
    let target = find(db, role)?.ok_or_else(|| err("roles.errors.notFound"))?;
    if !within(session, &target.permissions) {
        return Err(err("roles.errors.beyondOwn"));
    }
    let tx = db.unchecked_transaction().map_err(internal)?;
    for user_id in user_ids {
        if *user_id == session.user_id {
            return Err(err("roles.errors.ownRole"));
        }
        let id = hex::decode(user_id).map_err(|_| err("roles.errors.unknownUser"))?;
        let current: String = tx
            .query_row("SELECT role FROM users WHERE id = ?1", [&id], |row| row.get(0))
            .optional()
            .map_err(internal)?
            .ok_or_else(|| err("roles.errors.unknownUser"))?;
        if !within(session, &permissions_of(&tx, &current)?) {
            return Err(err("roles.errors.beyondOwn"));
        }
        localdb::set_role(&tx, &id, role).map_err(internal)?;
    }
    tx.commit().map_err(internal)
}

/// Whether `key` is one of the assistant's permissions.
#[cfg(test)]
fn is_ai(key: &str) -> bool {
    key.starts_with("ai.")
}

/// What a test session of `role` (manager or staff, as first stored) may do.
#[cfg(test)]
pub fn test_permissions(role: &str) -> Vec<String> {
    if role == ROLE_MANAGER {
        all()
    } else {
        with_requirements(STAFF_PERMISSIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database(name: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("dental-roles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        localdb::create(&dir.join(localdb::DATABASE_FILE), &[14u8; 32]).unwrap()
    }

    fn session(user: u8, role: &str, permissions: Vec<String>) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode([user; 16]),
            username: String::new(),
            full_name: String::new(),
            role: role.into(),
            permissions,
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    fn manager(user: u8) -> SessionInfo {
        session(user, ROLE_MANAGER, all())
    }

    fn input(name: &str, permissions: &[&str]) -> RoleInput {
        RoleInput {
            name: name.into(),
            description: String::new(),
            permissions: permissions.iter().map(|p| p.to_string()).collect(),
        }
    }

    fn strings(permissions: &[&str]) -> Vec<String> {
        permissions.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn catalog_is_consistent() {
        for (index, info) in PERMISSIONS.iter().enumerate() {
            assert!(info.key.contains('.'), "{} has no group", info.key);
            assert!(PERMISSIONS[index + 1..].iter().all(|other| other.key != info.key), "{} twice", info.key);
            for required in info.requires {
                assert!(PERMISSIONS[..index].iter().any(|p| p.key == *required), "{} needs a later or unknown {required}", info.key);
            }
        }
        for template in TEMPLATES {
            assert_eq!(with_requirements(template.permissions), strings(template.permissions), "template {}", template.key);
        }
    }

    /// The 3D teeth: without their permissions both commands refuse, and seeing them does not allow changing them.
    #[test]
    fn teeth_need_their_permissions() {
        let without = session(2, "front-desk", strings(&[PATIENTS_VIEW]));
        for permission in [PATIENTS_TEETH, PATIENTS_TEETH_EDIT] {
            assert_eq!(require(&without, permission).unwrap_err().key, "roles.errors.denied", "{permission}");
            require(&manager(1), permission).unwrap();
        }
        let viewer = session(3, "front-desk", with_requirements(&[PATIENTS_TEETH]));
        require(&viewer, PATIENTS_TEETH).unwrap();
        assert_eq!(require(&viewer, PATIENTS_TEETH_EDIT).unwrap_err().key, "roles.errors.denied");
    }

    /// Expenses and suppliers are new: no role but the manager's (and the accountant
    /// template's) has them, so their commands refuse everyone else.
    #[test]
    fn expenses_and_suppliers_need_their_permissions() {
        let staff = session(2, ROLE_STAFF, test_permissions(ROLE_STAFF));
        for permission in [EXPENSES_VIEW, EXPENSES_RECORD, EXPENSES_MANAGE_ALL, SUPPLIERS_VIEW, SUPPLIERS_MANAGE] {
            assert_eq!(require(&staff, permission).unwrap_err().key, "roles.errors.denied", "{permission}");
            require(&manager(1), permission).unwrap();
        }
        let accountant = TEMPLATES.iter().find(|t| t.key == "accountant").unwrap();
        assert!(accountant.permissions.contains(&SUPPLIERS_MANAGE) && accountant.permissions.contains(&EXPENSES_MANAGE_ALL));
        assert_eq!(with_requirements(&[SUPPLIERS_MANAGE]), strings(&[SUPPLIERS_VIEW, SUPPLIERS_MANAGE]));
    }

    /// Phone use (mobile spec AC-55): needs ai.use, no template or stored role has it, the manager has it.
    #[test]
    fn mobile_use_needs_the_assistant_and_is_off_by_default() {
        assert_eq!(with_requirements(&[MOBILE_USE]), strings(&[AI_USE, MOBILE_USE]));
        assert!(TEMPLATES.iter().all(|template| !template.permissions.contains(&MOBILE_USE)));
        let staff = session(2, ROLE_STAFF, test_permissions(ROLE_STAFF));
        assert_eq!(require(&staff, MOBILE_USE).unwrap_err().key, "roles.errors.denied");
        require(&manager(1), MOBILE_USE).unwrap();
    }

    /// Files to the phone have a permission of their own: no template has it, and phone use alone does not bring it.
    #[test]
    fn files_to_the_phone_need_their_own_permission() {
        assert_eq!(with_requirements(&[MOBILE_FILES]), strings(&[AI_USE, MOBILE_USE, MOBILE_FILES]));
        assert!(TEMPLATES.iter().all(|template| !template.permissions.contains(&MOBILE_FILES)));
        let phone_user = session(2, ROLE_STAFF, with_requirements(&[MOBILE_USE]));
        assert_eq!(require(&phone_user, MOBILE_FILES).unwrap_err().key, "roles.errors.denied");
        require(&manager(1), MOBILE_FILES).unwrap();
    }

    /// The speech model is downloaded by whoever may use the assistant, and by nobody else.
    #[test]
    fn the_speech_model_needs_the_permission_to_use_the_assistant() {
        let without = session(2, "front-desk", strings(&[PATIENTS_VIEW]));
        assert_eq!(require(&without, AI_USE).unwrap_err().key, "roles.errors.denied");
        require(&session(3, "front-desk", strings(&[AI_USE])), AI_USE).unwrap();
    }

    /// Payments to colleagues are new: no stored role has them, and expenses do not open them.
    #[test]
    fn colleague_payments_need_their_permissions() {
        let staff = session(2, ROLE_STAFF, test_permissions(ROLE_STAFF));
        for permission in [COLLEAGUE_PAYMENTS_OWN, COLLEAGUE_PAYMENTS_VIEW_ALL, COLLEAGUE_PAYMENTS_RECORD] {
            assert_eq!(require(&staff, permission).unwrap_err().key, "roles.errors.denied", "{permission}");
            require(&manager(1), permission).unwrap();
        }
        assert_eq!(with_requirements(&[EXPENSES_MANAGE_ALL]), strings(&[EXPENSES_VIEW, EXPENSES_RECORD, EXPENSES_MANAGE_ALL]));
        assert_eq!(with_requirements(&[COLLEAGUE_PAYMENTS_RECORD]), strings(&[COLLEAGUE_PAYMENTS_VIEW_ALL, COLLEAGUE_PAYMENTS_RECORD]));
    }

    /// The financial summary is new: only the manager's role (and the accountant template) has it.
    #[test]
    fn messages_need_their_permission() {
        let receptionist = TEMPLATES.iter().find(|t| t.key == "receptionist").unwrap();
        let without = session(2, "front-desk", strings(&[PATIENTS_VIEW]));
        assert_eq!(require(&without, MESSAGES_USE).unwrap_err().key, "roles.errors.denied");
        require(&session(3, ROLE_STAFF, test_permissions(ROLE_STAFF)), MESSAGES_USE).unwrap();
        let texts_only = session(2, "front-desk", strings(&[MESSAGES_USE]));
        assert_eq!(require(&texts_only, MESSAGES_FILES).unwrap_err().key, "roles.errors.denied");
        require(&session(3, ROLE_STAFF, test_permissions(ROLE_STAFF)), MESSAGES_FILES).unwrap();
        require(&manager(1), MESSAGES_USE).unwrap();
        assert!(receptionist.permissions.contains(&MESSAGES_USE));
    }

    #[test]
    fn reports_need_their_permission() {
        let staff = session(2, ROLE_STAFF, test_permissions(ROLE_STAFF));
        let accountant = TEMPLATES.iter().find(|t| t.key == "accountant").unwrap();
        for permission in [REPORTS_VIEW, REPORTS_TREATMENTS] {
            assert_eq!(require(&staff, permission).unwrap_err().key, "roles.errors.denied", "{permission}");
            require(&manager(1), permission).unwrap();
            assert!(accountant.permissions.contains(&permission));
        }
    }

    /// SEC-F-022: an assistant permission never brings an app permission with it, on saving
    /// or on reading a role; and no template or stored role starts with one (SEC-AS-5).
    #[test]
    fn ai_permissions_grant_no_app_permission() {
        let ai_keys: Vec<&str> = PERMISSIONS.iter().map(|p| p.key).filter(|key| is_ai(key)).collect();
        assert_eq!(ai_keys.len(), 10);
        for key in &ai_keys {
            assert!(with_requirements(&[*key]).iter().all(|granted| is_ai(granted)), "{key}");
        }
        for info in PERMISSIONS.iter().filter(|info| info.paired.is_some()) {
            assert!(is_ai(info.key), "only assistant keys are paired: {}", info.key);
            assert!(!is_ai(info.paired.unwrap()), "{} pairs with an app permission", info.key);
        }

        let db = database("ai-keys");
        let saved = save(&db, &manager(1), None, &input("Robot", &ai_keys), 1).unwrap();
        assert!(saved.permissions.iter().all(|key| is_ai(key)), "saved: {:?}", saved.permissions);
        assert!(permissions_of(&db, &saved.id).unwrap().iter().all(|key| is_ai(key)), "read back");

        for template in TEMPLATES {
            assert!(template.permissions.iter().all(|key| !is_ai(key)), "template {}", template.key);
        }
        assert!(permissions_of(&db, ROLE_STAFF).unwrap().iter().all(|key| !is_ai(key)));
        assert!(ai_keys.iter().all(|key| all().iter().any(|p| p == key)), "the manager has them all");
    }

    /// An assistant permission brings the assistant permissions it is no use without, on saving
    /// a role and on reading one saved before that rule; the app permissions stay as they were.
    #[test]
    fn ai_permissions_bring_the_ones_they_need() {
        let db = database("ai-links");
        let app = [PATIENTS_VIEW, APPOINTMENTS_VIEW];
        let booking = [AI_USE, AI_PATIENTS_SEARCH, AI_APPOINTMENTS_VIEW, AI_APPOINTMENTS_CREATE];
        for (key, brought) in [
            (AI_APPOINTMENTS_CREATE, booking.to_vec()),
            (AI_APPOINTMENTS_AUTO_CREATE, [&booking[..], &[AI_APPOINTMENTS_AUTO_CREATE]].concat()),
            (AI_APPOINTMENTS_EDIT, vec![AI_USE, AI_APPOINTMENTS_VIEW, AI_APPOINTMENTS_EDIT]),
            (AI_APPOINTMENTS_CANCEL, vec![AI_USE, AI_APPOINTMENTS_VIEW, AI_APPOINTMENTS_CANCEL]),
            (AI_PAYMENTS_RECORD, vec![AI_USE, AI_PATIENTS_SEARCH, AI_PAYMENTS_RECORD]),
            (AI_EMPLOYEES_ADD, vec![AI_USE, AI_EMPLOYEES_ADD]),
            (MOBILE_USE, vec![AI_USE, MOBILE_USE]),
            (MOBILE_FILES, vec![AI_USE, MOBILE_USE, MOBILE_FILES]),
        ] {
            let ticked = [&app[..], &[key]].concat();
            let expected = strings(&[&app[..], &brought].concat());
            let saved = save(&db, &manager(1), None, &input(key, &ticked), 1).unwrap();
            assert_eq!(saved.permissions, expected, "saved {key}");

            let old = serde_json::to_string(&ticked).unwrap();
            db.execute("UPDATE roles SET permissions = ?2 WHERE id = ?1", params![saved.id, old]).unwrap();
            assert_eq!(permissions_of(&db, &saved.id).unwrap(), expected, "read {key}");
            let listed = list(&db, &manager(1)).unwrap().into_iter().find(|role| role.id == saved.id).unwrap();
            assert_eq!(listed.permissions, expected, "listed {key}");
        }
    }

    #[test]
    fn built_in_roles() {
        let db = database("built-in");
        assert_eq!(permissions_of(&db, ROLE_MANAGER).unwrap(), all());
        assert_eq!(permissions_of(&db, ROLE_STAFF).unwrap(), strings(STAFF_PERMISSIONS));
        assert!(permissions_of(&db, "gone").unwrap().is_empty());

        let roles = list(&db, &manager(1)).unwrap();
        assert_eq!(roles.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), [ROLE_MANAGER, ROLE_STAFF]);
        assert_eq!(save(&db, &manager(1), Some(ROLE_MANAGER), &input("Boss", &[]), 1).unwrap_err().key, "roles.errors.managerFixed");
        assert_eq!(delete(&db, &manager(1), ROLE_STAFF).unwrap_err().key, "roles.errors.defaultRole");
        // The staff role can be renamed and changed.
        let staff = save(&db, &manager(1), Some(ROLE_STAFF), &input("Team", &[APPOINTMENTS_VIEW]), 1).unwrap();
        assert_eq!(staff.permissions, strings(&[PATIENTS_VIEW, APPOINTMENTS_VIEW]));
        assert_eq!(permissions_of(&db, ROLE_STAFF).unwrap(), staff.permissions);
    }

    #[test]
    fn saving_checks_the_role() {
        let db = database("save");
        let boss = manager(1);
        let made = save(&db, &boss, None, &input("  Reception ", &[FINANCE_RECORD, "unknown.key"]), 5).unwrap();
        assert_eq!(made.name, "Reception");
        assert_eq!(made.permissions, strings(&[PATIENTS_VIEW, TREATMENTS_VIEW, FINANCE_VIEW, FINANCE_RECORD]), "needed ones added, unknown dropped");
        assert_eq!(made.id.len(), 32);

        assert_eq!(save(&db, &boss, None, &input(" ", &[]), 5).unwrap_err().key, "roles.errors.nameRequired");
        assert_eq!(save(&db, &boss, None, &input(&"x".repeat(61), &[]), 5).unwrap_err().key, "roles.errors.nameTooLong");
        assert_eq!(save(&db, &boss, None, &input("Reception", &[]), 5).unwrap_err().key, "roles.errors.duplicateName");
        // Its own name again is fine.
        save(&db, &boss, Some(&made.id), &input("Reception", &[]), 6).unwrap();
        assert_eq!(save(&db, &boss, Some("missing"), &input("X", &[]), 6).unwrap_err().key, "roles.errors.notFound");

        let staff = session(2, ROLE_STAFF, test_permissions(ROLE_STAFF));
        assert_eq!(save(&db, &staff, None, &input("Mine", &[]), 7).unwrap_err().key, "roles.errors.denied");
    }

    /// Someone who manages roles without being a manager never grants more than they have.
    #[test]
    fn no_one_grants_more_than_they_have() {
        let db = database("escalation");
        let boss = manager(1);
        let lead = save(&db, &boss, None, &input("Lead", &[ROLES_MANAGE, PATIENTS_EDIT]), 1).unwrap();
        let clerk = save(&db, &boss, None, &input("Clerk", &[PATIENTS_VIEW]), 1).unwrap();
        let admin = save(&db, &boss, None, &input("Admin", &[DATABASE_CLEAR]), 1).unwrap();
        for (user, role) in [(1u8, ROLE_MANAGER), (2, lead.id.as_str()), (3, clerk.id.as_str()), (4, ROLE_STAFF)] {
            localdb::record_login(&db, &[user; 16], &format!("u{user}"), "", role, 1).unwrap();
        }
        let lead_session = session(2, &lead.id, lead.permissions.clone());

        let denied = |result: Result<(), Message>| assert_eq!(result.unwrap_err().key, "roles.errors.beyondOwn");
        denied(save(&db, &lead_session, None, &input("Wider", &[DATABASE_CLEAR]), 2).map(drop));
        denied(save(&db, &lead_session, Some(&admin.id), &input("Admin", &[]), 2).map(drop));
        denied(delete(&db, &lead_session, &admin.id));
        // The manager role, and anyone with more than the lead has.
        denied(assign(&db, &lead_session, &[hex::encode([3u8; 16])], ROLE_MANAGER));
        denied(assign(&db, &lead_session, &[hex::encode([1u8; 16])], &clerk.id));
        denied(assign(&db, &lead_session, &[hex::encode([4u8; 16])], &clerk.id));
        assert_eq!(
            save(&db, &lead_session, Some(&lead.id), &input("Lead", &[]), 2).unwrap_err().key,
            "roles.errors.ownRole"
        );
        assert_eq!(
            assign(&db, &lead_session, &[hex::encode([2u8; 16])], &clerk.id).unwrap_err().key,
            "roles.errors.ownRole"
        );

        // Within their own permissions they manage freely.
        let helper = save(&db, &lead_session, None, &input("Helper", &[PATIENTS_EDIT]), 2).unwrap();
        assign(&db, &lead_session, &[hex::encode([3u8; 16])], &helper.id).unwrap();
        let role: String = db.query_row("SELECT role FROM users WHERE id = ?1", [[3u8; 16]], |row| row.get(0)).unwrap();
        assert_eq!(role, helper.id);
    }

    #[test]
    fn assigning_is_all_or_none() {
        let db = database("assign");
        let boss = manager(1);
        let clerk = save(&db, &boss, None, &input("Clerk", &[PATIENTS_VIEW]), 1).unwrap();
        localdb::record_login(&db, &[2; 16], "nurse", "", ROLE_STAFF, 1).unwrap();
        let users = [hex::encode([2u8; 16]), hex::encode([9u8; 16])];
        assert_eq!(assign(&db, &boss, &users, &clerk.id).unwrap_err().key, "roles.errors.unknownUser");
        let role: String = db.query_row("SELECT role FROM users", [], |row| row.get(0)).unwrap();
        assert_eq!(role, ROLE_STAFF, "nobody changed");
        assert_eq!(assign(&db, &boss, &users[..1], "missing").unwrap_err().key, "roles.errors.notFound");

        assign(&db, &boss, &users[..1], &clerk.id).unwrap();
        assert_eq!(delete(&db, &boss, &clerk.id).unwrap_err().key, "roles.errors.inUse");
        assign(&db, &boss, &users[..1], ROLE_MANAGER).unwrap();
        delete(&db, &boss, &clerk.id).unwrap();
        assert!(find(&db, &clerk.id).unwrap().is_none());
    }
}
