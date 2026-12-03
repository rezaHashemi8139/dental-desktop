import { useCallback, useEffect, useState } from "react";
import { HistoryIcon, LoaderCircleIcon, UserCheckIcon, UserPlusIcon, UsersRoundIcon, UserXIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { listEmployees, type Employee } from "@/lib/employment";
import { EmploymentHistoryDialog } from "@/components/employment-history-dialog";
import { EndEmploymentDialog } from "@/components/end-employment-dialog";
import { MemberDialog } from "@/components/member-dialog";
import { RestartEmploymentDialog } from "@/components/restart-employment-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

/** What is open over the page, for which employee. */
type Open = { kind: "history" | "end" | "restart"; employee: Employee };

/**
 * /employees: everyone who works or worked at the clinic, from the server (which
 * keeps and enforces employment), with their status, when their current or latest
 * employment started and when it ended. Each has their history; the clinic owner
 * can end an active employee's employment or restart an ended one's (Rust and the
 * server check it again). Those allowed may add a new colleague. Needs the server:
 * loaded again when it comes back.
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
  const dialogFor = (kind: Open["kind"]) => (open?.kind === kind ? open.employee : null);
  const close = () => setOpen(null);
  const changed = () => {
    close();
    void load();
  };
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
            <Button size="sm" onClick={() => setAdding(true)}>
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
          <div className="overflow-x-auto rounded-lg border">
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
                  return (
                    <tr key={employee.userId} className={active ? undefined : "text-muted-foreground"}>
                      <td className="px-3 py-2.5">
                        <span className="flex flex-wrap items-center gap-2">
                          <span className="font-medium">{employee.fullName}</span>
                          {employee.isOwner && <Badge variant="outline">{t("employees.owner")}</Badge>}
                          {employee.userId === session.userId && <Badge variant="outline">{t("employees.you")}</Badge>}
                        </span>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap">
                        <Badge variant={active ? "secondary" : "destructive"}>{t(`employees.status.${employee.status}`)}</Badge>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">{date(employee.startedAt)}</td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">{date(employee.endedAt)}</td>
                      <td className="px-3 py-2.5">
                        <span className="flex items-center justify-end gap-1">
                          <Button variant="ghost" size="sm" onClick={() => setOpen({ kind: "history", employee })}>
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
      </CardContent>

      <EmploymentHistoryDialog employee={dialogFor("history")} onOpenChange={close} />
      <EndEmploymentDialog employee={dialogFor("end")} onOpenChange={close} onEnded={changed} />
      <RestartEmploymentDialog employee={dialogFor("restart")} onOpenChange={close} onRestarted={changed} />
      <MemberDialog open={adding} onOpenChange={setAdding} onCreated={() => void load()} />
    </Card>
  );
}
