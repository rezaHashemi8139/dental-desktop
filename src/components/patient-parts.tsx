import { useCallback, useEffect, useState, type ReactNode } from "react";
import { Link } from "@tanstack/react-router";
import { ArrowRightIcon, ChevronDownIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { Session } from "@/auth/session";
import { can } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import type { LocalUser, Patient, Treatment } from "@/lib/patients";
import type { PaymentList } from "@/lib/payments";
import { useSyncStatus } from "@/lib/sync";
import type { TreatmentFeeList } from "@/lib/treatment-fees";
import { cn } from "@/lib/utils";
import { OWED_CLASS, PAID_CLASS, type MoneyTotal } from "@/components/expense-parts";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

/**
 * Pieces shared by the patient pages: src/pages/patient-page.tsx (details,
 * alerts, recording treatments and payments), src/pages/patient-treatments-page.tsx
 * (the treatment record) and src/pages/patient-finance-page.tsx (the financial record).
 */

/** Width and spacing of every patient page. */
export const PATIENT_PAGE_CLASS = "flex w-full max-w-3xl flex-col gap-4";

/**
 * What a patient page shows, read with `load` (keep it stable with useCallback)
 * and again after each sync: other computers may have changed it.
 * `data` is undefined while loading.
 */
export function usePatientData<T>(load: () => Promise<T>) {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<RustMessage | null>(null);
  const { lastSyncedAt } = useSyncStatus();

  const reload = useCallback(async () => {
    try {
      setData(await load());
      setError(null);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }, [load]);

  useEffect(() => {
    void reload();
  }, [reload, lastSyncedAt]);

  return { data, error, reload };
}

/** The name shown for a user of this computer: null if they never logged in here. */
export function userNameIn(users: LocalUser[]) {
  return (id: string | null) => {
    const user = id ? users.find((candidate) => candidate.id === id) : undefined;
    return user ? user.fullName || user.username : null;
  };
}

/** Financial entries: whoever recorded one, or a role that manages them all, may change it. */
export function canChangeFinancial(session: Session, recordedBy: string) {
  return can(session, "finance.record") && (recordedBy === session.userId || can(session, "finance.manageAll"));
}

/** The treating doctor picked for a new treatment: the user logged in if a doctor, otherwise none yet. */
export function defaultPerformer(session: Session, users: LocalUser[]) {
  return users.some((user) => user.id === session.userId && user.isDoctor) ? session.userId : "";
}

/** The doctor picked for a new appointment: the user logged in if a doctor, otherwise the first doctor listed. */
export function defaultDoctor(session: Session, users: LocalUser[]) {
  return defaultPerformer(session, users) || (users.find((user) => user.isDoctor)?.id ?? "");
}

/** A treatment of this clinic, or the fee of one, as far as its name goes. */
type NamedTreatment = Pick<Treatment, "treatmentTypeId" | "treatmentTypeName" | "procedure">;

/**
 * A treatment's name and the detail that goes with it: its type, with its procedure
 * as detail; a treatment recorded before types existed has only its procedure.
 */
export function useTreatmentName() {
  const { t } = useTranslation();
  return (treatment: NamedTreatment) =>
    treatment.treatmentTypeId
      ? { title: treatment.treatmentTypeName ?? t("treatments.typeMissing"), detail: treatment.procedure }
      : { title: treatment.procedure, detail: "" };
}

/** A treatment's name on a line of a list, with its detail (useTreatmentName). */
export function TreatmentName({ treatment }: { treatment: NamedTreatment }) {
  const { title, detail } = useTreatmentName()(treatment);
  return (
    <>
      <span className="font-medium">{title}</span>
      {detail && <span className="text-muted-foreground">{detail}</span>}
    </>
  );
}

/** Back to the patient list, or, from one of a patient's records, back to the patient. */
export function PatientBackLink({ patientId }: { patientId?: string }) {
  const { t } = useTranslation();
  const icon = <ArrowRightIcon data-icon="inline-start" className="ltr:rotate-180" />;
  return (
    <Button asChild variant="ghost" size="sm" className="self-start">
      {patientId ? (
        <Link to="/patients/$patientId" params={{ patientId }}>
          {icon}
          {t("patients.records.back")}
        </Link>
      ) : (
        <Link to="/patients">
          {icon}
          {t("patients.back")}
        </Link>
      )}
    </Button>
  );
}

/** The top of one of a patient's records: which record, whose, and what can be added to it. */
export function PatientRecordHeader({
  icon,
  title,
  description,
  patient,
  actions,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  patient: Patient;
  actions: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle className="flex items-center gap-2">
              {icon}
              {title}
            </CardTitle>
            <CardDescription className="font-medium text-foreground">
              {patient.firstName} {patient.lastName} · {t("patients.fields.identityCode")}:{" "}
              <span dir="ltr">{patient.identity}</span>
            </CardDescription>
            <CardDescription>{description}</CardDescription>
          </div>
          <div className="flex flex-wrap gap-2">{actions}</div>
        </div>
      </CardHeader>
    </Card>
  );
}

/** What the patient owes, as the finance page's debts card shows it: the parts, then what is left or the patient's credit. */
export function useDebtTotals() {
  const { t } = useTranslation();
  return (fees: TreatmentFeeList, payments: PaymentList): { parts: MoneyTotal[]; result: MoneyTotal } => {
    const { balance, discounted, debt } = payments;
    return {
      parts: [
        { label: t("debts.totals.fees"), value: fees.total },
        { label: t("payments.totals.balance"), value: balance, className: PAID_CLASS },
        ...(discounted > 0 ? [{ label: t("payments.totals.discounted"), value: discounted }] : []),
      ],
      result:
        debt < 0
          ? { label: t("debts.totals.credit"), value: -debt, className: PAID_CLASS }
          : { label: t("debts.totals.remaining"), value: debt, className: debt > 0 ? OWED_CLASS : undefined },
    };
  };
}

/** The chevron of a disclosure's toggle: down when closed, up when open, turning unless motion is reduced. */
export function DisclosureChevron({ open, className }: { open: boolean; className?: string }) {
  return (
    <ChevronDownIcon
      aria-hidden
      className={cn(
        "size-4 shrink-0 text-muted-foreground transition-transform duration-200 motion-reduce:transition-none",
        open && "rotate-180",
        className,
      )}
    />
  );
}

/**
 * The body of a disclosure: it grows and fades in when `open` and shrinks away when closed, at once when the
 * system reduces motion (D-033). Closed, its content is neither shown, reachable with Tab nor read aloud.
 * A transition reverses from where it is, so a second click mid-way never jumps.
 */
export function CollapsibleBody({ id, open, children }: { id: string; open: boolean; children: ReactNode }) {
  return (
    <div
      id={id}
      inert={!open}
      className={cn(
        "grid transition-[grid-template-rows,opacity,visibility] duration-200 ease-out motion-reduce:transition-none",
        open ? "visible grid-rows-[1fr] opacity-100" : "invisible grid-rows-[0fr] opacity-0",
      )}
    >
      <div className="min-h-0 overflow-hidden">{children}</div>
    </div>
  );
}

/** The line shown where data is still being read. */
export function LoadingLine() {
  const { t } = useTranslation();
  return (
    <p className="flex items-center gap-2 text-sm text-muted-foreground">
      <LoaderCircleIcon className="size-4 animate-spin" />
      {t("patients.loading")}
    </p>
  );
}

/** What a patient page shows instead of the patient: an error, loading, or that there is no such patient. */
export function PatientPageStatus({
  backTo,
  error,
  loading,
}: {
  /** The patient, on one of their records; nothing on the patient's own page. */
  backTo?: string;
  error: RustMessage | null;
  loading: boolean;
}) {
  const { t } = useTranslation();
  if (!error && loading) return <LoadingLine />;
  return (
    <div className={PATIENT_PAGE_CLASS}>
      <PatientBackLink patientId={backTo} />
      <Alert variant={error ? "destructive" : "default"}>
        <AlertDescription>{error ? translateMessage(error) : t("patients.errors.notFound")}</AlertDescription>
      </Alert>
    </div>
  );
}
