import { useCallback, useEffect, useState } from "react";
import {
  HistoryIcon,
  LoaderCircleIcon,
  PencilIcon,
  StethoscopeIcon,
  Trash2Icon,
  UserCheckIcon,
  UserPlusIcon,
  UsersRoundIcon,
  UserXIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { listEmployees, type Employee } from "@/lib/employment";
import { deletePendingMember, listPendingMembers, setMemberDoctor, type PendingMember } from "@/lib/members";
import { useSyncStatus } from "@/lib/sync";
import { EmploymentHistoryDialog } from "@/components/employment-history-dialog";
import { EndEmploymentDialog } from "@/components/end-employment-dialog";
import { DoctorMedicalCodeDialog } from "@/components/doctor-medical-code-dialog";
import { MemberDialog } from "@/components/member-dialog";
import { MemberEditDialog } from "@/components/member-edit-dialog";
import { RestartEmploymentDialog } from "@/components/restart-employment-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** What is open over the page, for which employee. */
type Open = { kind: "history" | "end" | "restart" | "edit" | "doctor"; employee: Employee };

/**
 * /employees: everyone who works or worked at the clinic, from the server (which
 * keeps and enforces employment), with their status, when their current or latest
 * employment started and when it ended. Each has their history; the clinic owner
 * can end an active employee's employment or restart an ended one's (Rust and the
 * server check it again). Those allowed may add a new colleague and change every
 * detail of one who has not registered yet; a registered one's details are their
 * own, except whether they are a doctor, which only the owner sets. Needs the
 * server: loaded again when it comes back.
 */
export function EmployeesPage() {
  const { t } = useTranslation();
  const session = useSession();
  const formatDate = useFormatDate();
  const online = useConnectivity().status.state === "online";
  const [employees, setEmployees] = useState<Employee[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [adding, setAdding] = useState(false);
  // The employee whose doctor flag is being saved.
  const [saving, setSaving] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setEmployees(await listEmployees());
      setError(null);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load, online]);

  if (!session) return null;
  const canManage = session.isOwner && can(session, "employees.employment");
  const canEdit = can(session, "employees.edit");
  const canSetDoctor = session.isOwner && canEdit;
  const dialogFor = (kind: Open["kind"]) => (open?.kind === kind ? open.employee : null);
  const close = () => setOpen(null);
  const changed = () => {
    close();
    void load();
  };

  async function setDoctor(employee: Employee, isDoctor: boolean) {
    // A doctor needs a medical council code: asked for when none is on file.
    if (isDoctor && !employee.medicalCode) {
      setOpen({ kind: "doctor", employee });
      return;
    }
    setSaving(employee.userId);
    try {
      await setMemberDoctor(employee.userId, isDoctor);
      await load();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setSaving(null);
    }
  }
  const date = (seconds: number | null) =>
    seconds ? formatDate(seconds * 1000) : <span className="text-muted-foreground">—</span>;

  return (
    <Card className="w-full max-w-5xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <CardTitle className="flex items-center gap-2">
              <UsersRoundIcon className="size-5 text-muted-foreground" />
              {t("employees.title")}
            </CardTitle>
            <CardDescription>{t("employees.description")}</CardDescription>
          </div>
          {can(session, "employees.add") && (
            <Button size="sm" onClick={() => setAdding(true)} data-guide={t("guide.employees.add")}>
              <UserPlusIcon data-icon="inline-start" />
              {t("members.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {!employees ? (
          !error && (
            <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
              <LoaderCircleIcon className="size-4 animate-spin" />
              {t("employees.loading")}
            </p>
          )
        ) : (
          <div className="overflow-x-auto rounded-lg border" data-guide={t("guide.employees.list")} data-guide-title={t("employees.title")}>
            <table className="w-full text-sm">
              <thead>
                <tr className="border-b bg-muted/50 text-xs text-muted-foreground">
                  <th className="px-3 py-2 text-start font-normal">{t("employees.columns.name")}</th>
                  <th className="px-3 py-2 text-start font-normal">{t("employees.columns.status")}</th>
                  <th className="px-3 py-2 text-start font-normal">{t("employees.columns.started")}</th>
                  <th className="px-3 py-2 text-start font-normal">{t("employees.columns.ended")}</th>
                  <th className="px-3 py-2 text-end font-normal">{t("employees.columns.actions")}</th>
                </tr>
              </thead>
              <tbody className="divide-y">
                {employees.map((employee) => {
                  const active = employee.status === "active";
                  const registered = employee.username !== "";
                  return (
                    <tr key={employee.userId} className={active ? undefined : "text-muted-foreground"}>
                      <td className="px-3 py-2.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span className="font-medium">{employee.fullName}</span>
                          {employee.isOwner && <Badge variant="outline">{t("employees.owner")}</Badge>}
                          {employee.userId === session.userId && <Badge variant="outline">{t("employees.you")}</Badge>}
                          {employee.isDoctor && (
                            <Badge variant="outline">
                              <StethoscopeIcon />
                              {t("members.doctor.label")}
                            </Badge>
                          )}
                          {!registered && <Badge variant="secondary">{t("members.notRegistered")}</Badge>}
                        </span>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap">
                        <Badge variant={active ? "secondary" : "destructive"}>{t(`employees.status.${employee.status}`)}</Badge>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">{date(employee.startedAt)}</td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">{date(employee.endedAt)}</td>
                      <td className="px-3 py-2.5">
                        <span className="flex items-center justify-end gap-1">
                          {canSetDoctor && active && registered && (
                            <Label className="px-2 text-xs font-normal text-muted-foreground" data-guide={t("guide.employees.doctor")}>
                              <Switch
                                checked={employee.isDoctor}
                                disabled={!online || saving === employee.userId}
                                onCheckedChange={(checked) => setDoctor(employee, checked)}
                              />
                              {t("members.doctor.label")}
                            </Label>
                          )}
                          {canEdit && active && !registered && (
                            <Button
                              variant="ghost"
                              size="sm"
                              disabled={!online}
                              onClick={() => setOpen({ kind: "edit", employee })}
                              data-guide={t("guide.employees.edit")}
                            >
                              <PencilIcon data-icon="inline-start" />
                              {t("members.edit.open")}
                            </Button>
                          )}
                          <Button
                            variant="ghost"
                            size="sm"
                            onClick={() => setOpen({ kind: "history", employee })}
                            data-guide={t("guide.employees.history")}
                          >
                            <HistoryIcon data-icon="inline-start" />
                            {t("employees.actions.history")}
                          </Button>
                          {canManage && active && !employee.isOwner && (
                            <Button
                              variant="ghost"
                              size="sm"
                              className="text-destructive"
                              disabled={!online}
                              onClick={() => setOpen({ kind: "end", employee })}
                              data-guide={t("guide.employees.end")}
                            >
                              <UserXIcon data-icon="inline-start" />
                              {t("employees.actions.end")}
                            </Button>
                          )}
                          {canManage && !active && (
                            <Button
                              variant="ghost"
                              size="sm"
                              disabled={!online}
                              onClick={() => setOpen({ kind: "restart", employee })}
                              data-guide={t("guide.employees.restart")}
                            >
                              <UserCheckIcon data-icon="inline-start" />
                              {t("employees.actions.restart")}
                            </Button>
                          )}
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        {session.isAdmin && can(session, "employees.add") && <PendingMembers />}
      </CardContent>

      <EmploymentHistoryDialog employee={dialogFor("history")} onOpenChange={close} />
      <EndEmploymentDialog employee={dialogFor("end")} onOpenChange={close} onEnded={changed} />
      <RestartEmploymentDialog employee={dialogFor("restart")} onOpenChange={close} onRestarted={changed} />
      <MemberEditDialog employee={dialogFor("edit")} onOpenChange={close} onSaved={changed} />
      <DoctorMedicalCodeDialog employee={dialogFor("doctor")} onOpenChange={close} onSaved={changed} />
      <MemberDialog open={adding} onOpenChange={setAdding} onCreated={() => void load()} />
    </Card>
  );
}

/**
 * Colleagues added without the server, until a sync sends them (or the server
 * refuses them, with why): they are not employees yet. Works offline. Clinic admins
 * whose role may add colleagues (Rust checks the same).
 */
function PendingMembers() {
  const { t } = useTranslation();
  const [pending, setPending] = useState<PendingMember[]>([]);
  const [error, setError] = useState<RustMessage | null>(null);
  // The one being deleted.
  const [deleting, setDeleting] = useState<string | null>(null);
  // Adding one offline, or a sync sending them, changes the counts.
  const sync = useSyncStatus();

  const load = useCallback(() => {
    listPendingMembers().then(
      (list) => {
        setPending(list);
        setError(null);
      },
      (e) => setError(toRustMessage(e)),
    );
  }, []);

  useEffect(load, [load, sync.pending, sync.rejected, sync.lastSyncedAt]);

  async function remove(member: PendingMember) {
    setDeleting(member.id);
    try {
      await deletePendingMember(member.id);
      load();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setDeleting(null);
    }
  }

  if (pending.length === 0 && !error) return null;
  return (
    <section className="flex flex-col gap-2" data-guide={t("guide.employees.pending")} data-guide-title={t("members.pending.title")}>
      <h3 className="text-sm font-medium">{t("members.pending.title")}</h3>
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <ul className="flex flex-col divide-y rounded-lg border">
        {pending.map((member) => (
          <li key={member.id} className="flex items-center justify-between gap-4 px-3 py-2">
            <span className="flex min-w-0 flex-col gap-0.5">
              <span className="truncate text-sm font-medium">{member.fullName}</span>
              <span className="text-xs text-muted-foreground">
                {member.error ? translateMessage(member.error) : t("members.pending.waiting")}
              </span>
            </span>
            <Button
              variant="ghost"
              size="icon-xs"
              aria-label={t("members.pending.delete")}
              title={t("members.pending.delete")}
              disabled={deleting === member.id}
              onClick={() => remove(member)}
            >
              <Trash2Icon />
            </Button>
          </li>
        ))}
      </ul>
    </section>
  );
}
