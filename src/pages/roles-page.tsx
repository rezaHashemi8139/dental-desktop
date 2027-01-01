import { useCallback, useEffect, useState } from "react";
import { CopyIcon, EyeIcon, LoaderCircleIcon, PencilIcon, PlusIcon, ShieldCheckIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { Session } from "@/auth/session";
import { useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { listLocalUsers, type LocalUser } from "@/lib/patients";
import {
  assignRole,
  canChangeRole,
  deleteRole,
  grant,
  isBuiltIn,
  listRoles,
  MANAGER_ROLE,
  permissionCatalog,
  STAFF_ROLE,
  within,
  type Permission,
  type PermissionCatalog,
  type Role,
} from "@/lib/roles";
import { RoleAccessDialog, useRoleName } from "@/components/role-access";
import { NEW_ROLE, RoleEditorDialog, type RoleDraft } from "@/components/role-editor-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

interface RolesData {
  catalog: PermissionCatalog;
  roles: Role[];
  users: LocalUser[];
}

/** What is open over the page. */
type Open =
  | { kind: "edit"; draft: RoleDraft | typeof NEW_ROLE }
  | { kind: "access"; title: string; description: string; permissions: Permission[] }
  | { kind: "delete"; role: Role };

/**
 * /roles: who may do what in the clinic on this computer. Two tabs: the roles,
 * each with how much it allows and who has it, to look at, edit, copy or delete,
 * and new ones from scratch or a template; and the employees, each with their
 * role, to change one at a time or many at once, and what it lets them do.
 * Roles are kept on this computer only and work offline (src/lib/roles.ts); Rust
 * refuses what the user may not do whatever this page shows.
 */
export function RolesPage() {
  const { t } = useTranslation();
  const session = useSession();
  const roleName = useRoleName();
  const [data, setData] = useState<RolesData | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [open, setOpen] = useState<Open | null>(null);

  const load = useCallback(async () => {
    try {
      const [catalog, roles, users] = await Promise.all([permissionCatalog(), listRoles(), listLocalUsers()]);
      setData({ catalog, roles, users });
      setError(null);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // The app layout leaves for /login when there is no session.
  if (!session) return null;

  const close = () => setOpen(null);
  const saved = () => {
    close();
    void load();
  };
  const showAccess = (title: string, description: string, permissions: Permission[]) =>
    setOpen({ kind: "access", title, description, permissions });

  return (
    <Card className="w-full max-w-4xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <CardTitle className="flex items-center gap-2">
              <ShieldCheckIcon className="size-5 text-muted-foreground" />
              {t("roles.page.title")}
            </CardTitle>
            <CardDescription>{t("roles.page.description")}</CardDescription>
          </div>
          <Button
            disabled={!data}
            onClick={() => setOpen({ kind: "edit", draft: NEW_ROLE })}
            data-guide={t("guide.roles.add")}
          >
            <PlusIcon data-icon="inline-start" />
            {t("roles.list.add")}
          </Button>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <Alert>
          <ShieldCheckIcon />
          <AlertDescription>{t("roles.page.localHint")}</AlertDescription>
        </Alert>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {!data ? (
          !error && (
            <p className="flex items-center gap-2 text-sm text-muted-foreground">
              <LoaderCircleIcon className="size-4 animate-spin" />
              {t("roles.page.loading")}
            </p>
          )
        ) : (
          <Tabs defaultValue="roles">
            <TabsList data-guide={t("guide.roles.tabs")} data-guide-title={t("guide.titles.tabs")}>
              <TabsTrigger value="roles">{t("roles.tabs.roles", { count: data.roles.length })}</TabsTrigger>
              <TabsTrigger value="employees">{t("roles.tabs.employees", { count: data.users.length })}</TabsTrigger>
            </TabsList>
            <TabsContent value="roles">
              <RoleList
                session={session}
                data={data}
                onAccess={(role) => showAccess(roleName(role), roleDescription(role), role.permissions)}
                onEdit={(role) =>
                  setOpen({
                    kind: "edit",
                    draft: { id: role.id, name: roleName(role), description: role.description, permissions: role.permissions },
                  })
                }
                onCopy={(role) =>
                  setOpen({
                    kind: "edit",
                    draft: {
                      id: null,
                      name: t("roles.editor.copyName", { name: roleName(role) }),
                      description: role.description,
                      // Only what the user may give.
                      permissions: grant(data.catalog, [], role.permissions.filter((key) => session.permissions.includes(key))),
                    },
                  })
                }
                onDelete={(role) => setOpen({ kind: "delete", role })}
              />
            </TabsContent>
            <TabsContent value="employees">
              <EmployeeList
                session={session}
                data={data}
                onChanged={load}
                onAccess={(user, role) =>
                  showAccess(
                    user.fullName || user.username,
                    role ? t("roles.employees.accessThrough", { role: roleName(role) }) : t("roles.employees.noRoleAccess"),
                    role?.permissions ?? [],
                  )
                }
              />
            </TabsContent>
          </Tabs>
        )}
      </CardContent>

      {data && (
        <>
          <RoleEditorDialog
            open={open?.kind === "edit"}
            onOpenChange={(next) => !next && close()}
            draft={open?.kind === "edit" ? open.draft : null}
            catalog={data.catalog}
            onSaved={saved}
          />
          <RoleAccessDialog
            open={open?.kind === "access"}
            onOpenChange={(next) => !next && close()}
            title={open?.kind === "access" ? open.title : ""}
            description={open?.kind === "access" ? open.description : ""}
            catalog={data.catalog}
            permissions={open?.kind === "access" ? open.permissions : []}
          />
          <DeleteRoleDialog
            role={open?.kind === "delete" ? open.role : null}
            users={open?.kind === "delete" ? data.users.filter((user) => user.role === open.role.id).length : 0}
            onClose={close}
            onDeleted={saved}
          />
        </>
      )}
    </Card>
  );

  /** A role's description, or what a built-in one is for. */
  function roleDescription(role: Role) {
    if (role.description) return role.description;
    if (role.id === MANAGER_ROLE) return t("roles.list.managerHint");
    if (role.id === STAFF_ROLE) return t("roles.list.staffHint");
    return "";
  }
}

/** Every role: how much it allows, who has it, and what can be done with it. */
function RoleList({
  session,
  data,
  onAccess,
  onEdit,
  onCopy,
  onDelete,
}: {
  session: Session;
  data: RolesData;
  onAccess: (role: Role) => void;
  onEdit: (role: Role) => void;
  onCopy: (role: Role) => void;
  onDelete: (role: Role) => void;
}) {
  const { t } = useTranslation();
  const roleName = useRoleName();
  const total = data.catalog.permissions.length;
  return (
    <ul className="flex flex-col divide-y rounded-lg border" data-guide={t("guide.roles.list")} data-guide-title={t("roles.page.title")}>
      {data.roles.map((role) => {
        const members = data.users.filter((user) => user.role === role.id);
        const changeable = canChangeRole(session, role);
        const hint = role.description || (role.id === MANAGER_ROLE ? t("roles.list.managerHint") : role.id === STAFF_ROLE ? t("roles.list.staffHint") : "");
        return (
          <li key={role.id} className="flex flex-wrap items-start gap-3 p-3 text-sm">
            <div className="flex min-w-0 flex-1 flex-col gap-1.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-medium">{roleName(role)}</span>
                {role.id === MANAGER_ROLE && <Badge variant="secondary">{t("roles.list.fullAccess")}</Badge>}
                {role.id === STAFF_ROLE && <Badge variant="secondary">{t("roles.list.default")}</Badge>}
                {role.id === session.role && <Badge variant="outline">{t("roles.list.yours")}</Badge>}
              </div>
              {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <div className="h-1.5 w-24 overflow-hidden rounded-full bg-muted" aria-hidden>
                  <div className="h-full rounded-full bg-primary" style={{ width: `${(role.permissions.length / total) * 100}%` }} />
                </div>
                <span className="tabular-nums">{t("roles.summary.count", { count: role.permissions.length, total })}</span>
              </div>
              <p className="text-xs text-muted-foreground">
                {members.length > 0
                  ? t("roles.list.employees", {
                      names: members.map((user) => user.fullName || user.username).join(t("roles.editor.listSeparator")),
                    })
                  : t("roles.list.noEmployees")}
              </p>
              {!changeable && role.id !== MANAGER_ROLE && (
                <p className="text-xs text-muted-foreground">
                  {role.id === session.role ? t("roles.list.ownRole") : t("roles.list.beyondOwn")}
                </p>
              )}
            </div>
            <div className="flex items-center gap-1">
              <RoleAction icon={EyeIcon} label={t("roles.list.access")} guide={t("guide.roles.access")} onClick={() => onAccess(role)} />
              {changeable && (
                <RoleAction icon={PencilIcon} label={t("roles.list.edit")} guide={t("guide.roles.edit")} onClick={() => onEdit(role)} />
              )}
              <RoleAction icon={CopyIcon} label={t("roles.list.copy")} guide={t("guide.roles.copy")} onClick={() => onCopy(role)} />
              {changeable && !isBuiltIn(role) && (
                <RoleAction
                  icon={Trash2Icon}
                  label={t("roles.list.delete")}
                  guide={t("guide.roles.delete")}
                  destructive
                  onClick={() => onDelete(role)}
                />
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}

function RoleAction({
  icon: Icon,
  label,
  guide,
  destructive,
  onClick,
}: {
  icon: typeof EyeIcon;
  label: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  destructive?: boolean;
  onClick: () => void;
}) {
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      className={destructive ? "text-destructive" : undefined}
      aria-label={label}
      title={label}
      data-guide={guide}
      onClick={onClick}
    >
      <Icon />
    </Button>
  );
}

/**
 * Every employee with their role: changed one at a time, or for everyone ticked at
 * once. Nobody changes their own role, nor that of someone with more than they have.
 */
function EmployeeList({
  session,
  data,
  onChanged,
  onAccess,
}: {
  session: Session;
  data: RolesData;
  onChanged: () => Promise<void>;
  onAccess: (user: LocalUser, role: Role | undefined) => void;
}) {
  const { t } = useTranslation();
  const roleName = useRoleName();
  const [selected, setSelected] = useState<string[]>([]);
  const [bulkRole, setBulkRole] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  const roleOf = (user: LocalUser) => data.roles.find((role) => role.id === user.role);
  const manageable = (user: LocalUser) => user.id !== session.userId && within(session, roleOf(user)?.permissions ?? []);
  const grantable = (role: Role) => within(session, role.permissions);
  const choosable = data.users.filter(manageable).map((user) => user.id);

  async function assign(userIds: string[], roleId: string) {
    setBusy(true);
    setError(null);
    try {
      await assignRole(userIds, roleId);
      setSelected([]);
      setBulkRole("");
      await onChanged();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setBusy(false);
    }
  }

  const roleOptions = data.roles.map((role) => (
    <SelectItem key={role.id} value={role.id} disabled={!grantable(role)}>
      {roleName(role)}
    </SelectItem>
  ));

  return (
    <div className="flex flex-col gap-3">
      <p className="text-xs text-muted-foreground">{t("roles.employees.hint")}</p>
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      {selected.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 rounded-lg border bg-muted/40 p-2">
          <span className="text-sm">{t("roles.employees.selected", { count: selected.length })}</span>
          <Select value={bulkRole} onValueChange={setBulkRole} disabled={busy}>
            <SelectTrigger className="w-48" aria-label={t("roles.employees.pickRole")}>
              <SelectValue placeholder={t("roles.employees.pickRole")} />
            </SelectTrigger>
            <SelectContent>{roleOptions}</SelectContent>
          </Select>
          <Button size="sm" disabled={!bulkRole || busy} onClick={() => assign(selected, bulkRole)}>
            {busy && <LoaderCircleIcon className="animate-spin" />}
            {t("roles.employees.assign")}
          </Button>
          <Button size="sm" variant="ghost" disabled={busy} onClick={() => setSelected([])}>
            {t("roles.employees.clearSelection")}
          </Button>
        </div>
      )}
      <ul
        className="flex flex-col divide-y rounded-lg border"
        data-guide={t("guide.roles.employees")}
        data-guide-title={t("guide.titles.colleagues")}
      >
        <li className="flex items-center gap-3 bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
          <Checkbox
            aria-label={t("roles.employees.selectAll")}
            data-guide={t("guide.roles.selectAll")}
            disabled={choosable.length === 0 || busy}
            checked={choosable.length > 0 && selected.length === choosable.length}
            onCheckedChange={(checked) => setSelected(checked === true ? choosable : [])}
          />
          <span className="flex-1">{t("roles.employees.name")}</span>
          <span className="w-48">{t("roles.employees.role")}</span>
          <span className="w-8" />
        </li>
        {data.users.map((user) => {
          const role = roleOf(user);
          const canManage = manageable(user);
          const name = user.fullName || user.username;
          return (
            <li key={user.id} className="flex items-center gap-3 px-3 py-2 text-sm">
              <Checkbox
                aria-label={t("roles.employees.select", { name })}
                disabled={!canManage || busy}
                checked={selected.includes(user.id)}
                onCheckedChange={(checked) =>
                  setSelected((current) => (checked === true ? [...current, user.id] : current.filter((id) => id !== user.id)))
                }
              />
              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="flex items-center gap-2 truncate">
                  {name}
                  {user.id === session.userId && <Badge variant="outline">{t("roles.employees.you")}</Badge>}
                </span>
                {!user.username && <span className="text-xs text-muted-foreground">{t("members.notRegistered")}</span>}
              </div>
              <Select value={role ? user.role : undefined} onValueChange={(roleId) => assign([user.id], roleId)} disabled={!canManage || busy}>
                <SelectTrigger
                  className="w-48"
                  aria-label={t("roles.employees.roleOf", { name })}
                  data-guide={t("guide.roles.role")}
                  data-guide-title={t("roles.employees.role")}
                >
                  <SelectValue placeholder={t("roles.employees.noRole")} />
                </SelectTrigger>
                <SelectContent>{roleOptions}</SelectContent>
              </Select>
              <RoleAction
                icon={EyeIcon}
                label={t("roles.employees.access")}
                guide={t("guide.roles.employeeAccess")}
                onClick={() => onAccess(user, role)}
              />
            </li>
          );
        })}
      </ul>
    </div>
  );
}

/** Asks before deleting a role; one that employees still have cannot be deleted. */
function DeleteRoleDialog({
  role,
  users,
  onClose,
  onDeleted,
}: {
  role: Role | null;
  /** How many employees have it. */
  users: number;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const { t } = useTranslation();
  const roleName = useRoleName();
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function confirm() {
    if (!role) return;
    setDeleting(true);
    setError(null);
    try {
      await deleteRole(role.id);
      onDeleted();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setDeleting(false);
    }
  }

  return (
    <Dialog
      open={role !== null}
      onOpenChange={(next) => {
        if (next || deleting) return;
        setError(null);
        onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("roles.deleteDialog.title")}</DialogTitle>
          <DialogDescription>
            {users > 0
              ? t("roles.errors.inUse", { count: users })
              : t("roles.deleteDialog.description", { name: role ? roleName(role) : "" })}
          </DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={deleting}>
            {t("roles.editor.cancel")}
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={deleting || users > 0}>
            {deleting && <LoaderCircleIcon className="animate-spin" />}
            {t("roles.deleteDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
