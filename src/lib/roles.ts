import { invoke } from "@tauri-apps/api/core";
import type { Session } from "@/auth/session";

/**
 * Roles and permissions of this computer's users (src-tauri/src/roles.rs), kept on
 * this computer only and usable offline. Every user has one role: the built-in
 * manager (everything, unchangeable), the built-in staff role every new user gets,
 * or one the clinic made. Rust checks every permission again; the app only hides
 * what the user may not do (`can` in src/auth/store.ts).
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

/** Every permission (roles::PERMISSIONS in src-tauri/src/roles.rs): "<group>.<action>". */
export type Permission =
  | "patients.view"
  | "patients.create"
  | "patients.edit"
  | "patients.alerts"
  | "patients.teeth"
  | "patients.teethEdit"
  | "patients.history"
  | "treatments.view"
  | "treatments.create"
  | "treatments.edit"
  | "treatments.delete"
  | "appointments.view"
  | "appointments.create"
  | "appointments.edit"
  | "appointments.cancel"
  | "finance.view"
  | "finance.record"
  | "finance.manageAll"
  | "expenses.view"
  | "expenses.record"
  | "expenses.manageAll"
  | "colleaguePayments.own"
  | "colleaguePayments.viewAll"
  | "colleaguePayments.record"
  | "suppliers.view"
  | "suppliers.manage"
  | "reports.view"
  | "reports.treatments"
  | "workHours.own"
  | "workHours.viewAll"
  | "workHours.manageAll"
  | "messages.use"
  | "messages.files"
  | "ai.use"
  | "ai.patients.search"
  | "ai.appointments.view"
  | "ai.appointments.create"
  | "ai.appointments.autoCreate"
  | "ai.appointments.edit"
  | "ai.appointments.cancel"
  | "ai.payments.record"
  | "ai.employees.add"
  | "ai.audit"
  | "mobile.use"
  | "mobile.files"
  | "employees.view"
  | "employees.employment"
  | "employees.add"
  | "employees.edit"
  | "employees.roles"
  | "settings.clinic"
  | "database.backup"
  | "database.restore"
  | "database.clear"
  | "database.share"
  | "database.conflicts";

type GroupOf<P> = P extends `${infer G}.${string}` ? G : never;
/** The part of the app a permission belongs to. */
export type PermissionGroup = Exclude<GroupOf<Permission>, "mobile">;

/** Each opens its page: recording or seeing working hours. */
export const WORK_HOURS_PERMISSIONS: Permission[] = ["workHours.own", "workHours.viewAll"];
/** Each opens the page of payments to colleagues: the user's own, or everyone's. */
export const COLLEAGUE_PAYMENTS_PERMISSIONS: Permission[] = ["colleaguePayments.own", "colleaguePayments.viewAll"];
/** Each opens the expenses pages: the clinic's expenses, or payments to colleagues. */
export const EXPENSES_SECTION_PERMISSIONS: Permission[] = ["expenses.view", ...COLLEAGUE_PAYMENTS_PERMISSIONS];
/** Each opens the database page, with its own action. */
export const DATABASE_PERMISSIONS: Permission[] = ["database.backup", "database.restore", "database.clear", "database.share", "database.conflicts"];

export const MANAGER_ROLE = "manager";
export const STAFF_ROLE = "staff";
type BuiltInRole = typeof MANAGER_ROLE | typeof STAFF_ROLE;

export interface PermissionInfo {
  key: Permission;
  /** The permissions it is no use without: a role that has it has these too. */
  requires: Permission[];
  /**
   * For an assistant permission: the app permission it works with. It is never granted
   * with it; the role page only offers the assistant permission while this one is on.
   */
  paired?: Permission;
}

/** Ready-made permissions to start a role from (roles::TEMPLATES). */
export interface RoleTemplate {
  key: "doctor" | "assistant" | "receptionist" | "accountant" | "staff";
  permissions: Permission[];
}

export interface PermissionCatalog {
  /** In the order the roles page shows them. */
  permissions: PermissionInfo[];
  templates: RoleTemplate[];
}

export interface Role {
  /** "manager", "staff", or 32 hex digits for a role the clinic made. */
  id: string;
  /** Empty for a built-in role until renamed: see `roleName`. */
  name: string;
  description: string;
  permissions: Permission[];
}

export interface RoleInput {
  name: string;
  description: string;
  permissions: Permission[];
}

export function permissionCatalog(): Promise<PermissionCatalog> {
  return invoke<PermissionCatalog>("permission_catalog");
}

/** Every role: the manager, staff, then the clinic's own by name. */
export function listRoles(): Promise<Role[]> {
  return invoke<Role[]>("list_roles");
}

/** Creates a role (`id` null) or changes one; its permissions get the ones they need. */
export function saveRole(id: string | null, role: RoleInput): Promise<Role> {
  return invoke<Role>("save_role", { id, role });
}

/** Deletes a role the clinic made, once nobody has it. */
export function deleteRole(id: string): Promise<void> {
  return invoke<void>("delete_role", { id });
}

/** Gives `roleId` to every user in `userIds`, all or none. */
export function assignRole(userIds: string[], roleId: string): Promise<void> {
  return invoke<void>("assign_role", { userIds, roleId });
}

/** The longest name and description of a role (MAX_NAME_CHARS, MAX_DESCRIPTION_CHARS in roles.rs). */
export const ROLE_NAME_MAX = 60;
export const ROLE_DESCRIPTION_MAX = 300;

export function isBuiltIn(role: Role): role is Role & { id: BuiltInRole } {
  return role.id === MANAGER_ROLE || role.id === STAFF_ROLE;
}

/**
 * Whether the logged-in user has every one of `permissions`: only then may they
 * grant them, or manage a role or user that has them (roles.rs checks the same).
 */
export function within(session: Session, permissions: Permission[]): boolean {
  return permissions.every((permission) => session.permissions.includes(permission));
}

/** Whether the logged-in user may edit or delete `role`: not the manager's, not their own, no more than theirs. */
export function canChangeRole(session: Session, role: Role): boolean {
  return role.id !== MANAGER_ROLE && role.id !== session.role && within(session, role.permissions);
}

/** The catalog's permissions by group, in catalog order. */
export function permissionGroups(catalog: PermissionCatalog): { group: PermissionGroup; permissions: PermissionInfo[] }[] {
  const groups = new Map<PermissionGroup, PermissionInfo[]>();
  for (const info of catalog.permissions) {
    const prefix = info.key.split(".")[0];
    // Phone use is part of the assistant (mobile spec, Permissions).
    const group = (prefix === "mobile" ? "ai" : prefix) as PermissionGroup;
    groups.set(group, [...(groups.get(group) ?? []), info]);
  }
  return [...groups].map(([group, permissions]) => ({ group, permissions }));
}

/** Whether `info` can be on next to `selected`: an assistant permission only with its app permission. */
export function isOffered(info: PermissionInfo, selected: Permission[]): boolean {
  return !info.paired || selected.includes(info.paired);
}

/** `selected` with `added` and everything they need, except assistant permissions whose app permission is off. */
export function grant(catalog: PermissionCatalog, selected: Permission[], added: Permission[]): Permission[] {
  const chosen = new Set([...selected, ...added]);
  // Requirements only point to earlier permissions (checked in roles.rs).
  for (const info of [...catalog.permissions].reverse()) {
    if (chosen.has(info.key)) info.requires.forEach((required) => chosen.add(required));
  }
  const granted = catalog.permissions.map((info) => info.key).filter((key) => chosen.has(key));
  return revoke(
    catalog,
    granted,
    catalog.permissions.filter((info) => !isOffered(info, granted)).map((info) => info.key),
  );
}

/** `selected` without `removed`, everything that needs them, and the assistant permissions paired with them. */
export function revoke(catalog: PermissionCatalog, selected: Permission[], removed: Permission[]): Permission[] {
  const dropped = new Set(removed);
  for (const info of catalog.permissions) {
    const paired = info.paired !== undefined && dropped.has(info.paired);
    if (paired || info.requires.some((required) => dropped.has(required))) dropped.add(info.key);
  }
  return selected.filter((key) => !dropped.has(key));
}
