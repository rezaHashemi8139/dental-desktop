import { useEffect, useState } from "react";
import { HistoryIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useFormatDate } from "@/i18n/calendar";
import { employmentHistory, type Actor, type Employee, type EmploymentPeriod } from "@/lib/employment";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * An employee's employment history at this clinic, from the server: each period
 * oldest first, with when and by whom it started and ended, why it ended, and
 * whether it was a restart. Read only. Opened from the employees page.
 */
export function EmploymentHistoryDialog({
  employee,
  onOpenChange,
}: {
  /** Open while set. */
  employee: Employee | null;
  onOpenChange: (open: boolean) => void;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open={!!employee} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <HistoryIcon className="size-5 text-muted-foreground" />
            {t("employees.history.title", { name: employee?.fullName ?? "" })}
          </DialogTitle>
          <DialogDescription>{t("employees.history.description")}</DialogDescription>
        </DialogHeader>
        {/* Loaded again each time the dialog opens. */}
        {employee && <HistoryList userId={employee.userId} />}
      </DialogContent>
    </Dialog>
  );
}

function HistoryList({ userId }: { userId: string }) {
  const { t } = useTranslation();
  const [periods, setPeriods] = useState<EmploymentPeriod[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  useEffect(() => {
    let current = true;
    employmentHistory(userId)
      .then((loaded) => current && setPeriods(loaded))
      .catch((e) => current && setError(toRustMessage(e)));
    return () => {
      current = false;
    };
  }, [userId]);

  if (error) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }
  if (!periods) {
    return (
      <p className="flex items-center gap-2 text-sm text-muted-foreground">
        <LoaderCircleIcon className="size-4 animate-spin" />
        {t("employees.history.loading")}
      </p>
    );
  }
  if (periods.length === 0) return <p className="text-sm text-muted-foreground">{t("employees.history.empty")}</p>;
  return (
    <ol className="flex flex-col gap-3">
      {periods.map((period, index) => (
        <PeriodItem key={period.startedAt} period={period} number={index + 1} />
      ))}
    </ol>
  );
}

function PeriodItem({ period, number }: { period: EmploymentPeriod; number: number }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const date = (seconds: number) => formatDate(seconds * 1000, { dateStyle: "medium", timeStyle: "short" });
  return (
    <li className="flex flex-col gap-2 rounded-lg border p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{t("employees.history.period", { number })}</span>
        {period.restarted && <Badge variant="secondary">{t("employees.history.restarted")}</Badge>}
        {period.endedAt === null && <Badge>{t("employees.status.active")}</Badge>}
      </div>
      <HistoryRow label={t("employees.history.started")} when={date(period.startedAt)} actor={period.startedBy} />
      {period.endedAt !== null && period.endedBy && (
        <HistoryRow label={t("employees.history.ended")} when={date(period.endedAt)} actor={period.endedBy} />
      )}
      {period.reason && (
        <p className="text-muted-foreground">
          {t("employees.history.reason")}: <span className="text-foreground">{period.reason}</span>
        </p>
      )}
    </li>
  );
}

function HistoryRow({ label, when, actor }: { label: string; when: string; actor: Actor }) {
  const { t } = useTranslation();
  const by = t(`employees.actors.${actor.type}`);
  return (
    <p className="flex flex-wrap gap-x-2 text-muted-foreground">
      <span>{label}:</span>
      <span className="text-foreground tabular-nums">{when}</span>
      <span>{actor.fullName ? t("employees.history.byNamed", { by, name: actor.fullName }) : t("employees.history.by", { by })}</span>
    </p>
  );
}
