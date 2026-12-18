import { useCallback, useState, type ReactNode } from "react";
import { Link } from "@tanstack/react-router";
import {
  ArrowDownLeftIcon,
  ArrowUpRightIcon,
  CalendarClockIcon,
  FileTextIcon,
  HistoryIcon,
  PlusIcon,
  ReceiptIcon,
  Undo2Icon,
  WalletIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { translateMessage, type RustMessage } from "@/i18n/message";
import { useAppointments } from "@/lib/appointments";
import { financeEntries, clampPage, pageRows, PATIENT_PAGE_SIZE, type FinanceEntry } from "@/lib/patient-page";
import { listTreatments, type LocalUser, type Treatment } from "@/lib/patients";
import { listPayments, type PaymentList } from "@/lib/payments";
import { listTreatmentFees, type TreatmentFeeList } from "@/lib/treatment-fees";
import { typeRefusal } from "@/lib/treatment-types";
import { cn } from "@/lib/utils";
import { AppointmentList } from "@/components/appointment-list";
import { DiscountedAmount } from "@/components/discounted-amount";
import { OWED_CLASS, PAID_CLASS } from "@/components/expense-parts";
import { ListPagination } from "@/components/list-pagination";
import { LoadingLine, TreatmentName, useDebtTotals, usePatientData, userNameIn } from "@/components/patient-parts";
import { SyncBadge } from "@/components/sync-badge";
import { ToothBadge } from "@/components/tooth-mark";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader } from "@/components/ui/card";

/**
 * The work sections of the patient page (D-012, D-017): appointments, this clinic's latest treatments and the
 * patient's finance, each with its own actions in its header. Treatments and finance are read here, each only
 * when the section is shown (that is, with its permission) and apart from the patient, so a refusal or an error
 * stays in its section (SEC-F-018). Their data lives in component state only.
 */

const ROW_LINE_CLASS = "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[13px]/5.5 [overflow-wrap:anywhere]";
const ROW_META_CLASS = "text-xs/5 text-muted-foreground";
const LIST_CLASS = "flex flex-col divide-y rounded-lg border";

/** A section's header: icon and title (and a badge) at the start, its actions at the end, an optional note under them. */
function SectionHeader({
  icon,
  title,
  badge,
  actions,
  note,
}: {
  icon: ReactNode;
  title: string;
  badge?: ReactNode;
  actions?: ReactNode;
  note?: string;
}) {
  return (
    <CardHeader className="gap-0.5">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <div className="flex min-w-0 flex-auto flex-wrap items-center gap-2">
          <h3 className="flex items-center gap-2 text-base font-medium">
            {icon}
            {title}
          </h3>
          {badge}
        </div>
        {actions && <div className="ms-auto flex flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {note && <CardDescription className="text-xs/5">{note}</CardDescription>}
    </CardHeader>
  );
}

/** A record's data as read for one patient: it is not shown for another (after an identity code correction). */
function loadedFor<T extends { patientId: string }>(data: T | undefined, patientId: string) {
  return data?.patientId === patientId ? data : undefined;
}

function SectionError({ error }: { error: RustMessage }) {
  return (
    <Alert variant="destructive">
      <AlertDescription>{translateMessage(error)}</AlertDescription>
    </Alert>
  );
}

/** The patient's appointments with this clinic from today on, and the way to book one (`onAdd`, if the role allows). */
export function AppointmentsSection({ patientId, users, onAdd }: { patientId: string; users: LocalUser[]; onAdd?: () => void }) {
  const { t } = useTranslation();
  const [from] = useState(() => new Date().setHours(0, 0, 0, 0));
  const appointments = useAppointments({ from, to: Number.MAX_SAFE_INTEGER, patientId });
  return (
    <Card size="sm">
      <SectionHeader
        icon={<CalendarClockIcon className="size-5 text-muted-foreground" />}
        title={t("appointments.title")}
        note={t("appointments.patientDescription")}
        actions={
          onAdd && (
            <Button variant="outline" size="sm" onClick={onAdd}>
              <PlusIcon data-icon="inline-start" />
              {t("appointments.add")}
            </Button>
          )
        }
      />
      <CardContent>
        {appointments === undefined ? (
          <LoadingLine />
        ) : appointments.length ? (
          <AppointmentList appointments={appointments} users={users} view="patient" />
        ) : (
          <p className="text-sm text-muted-foreground">{t("appointments.empty")}</p>
        )}
      </CardContent>
    </Card>
  );
}

/**
 * This clinic's treatments of the patient, newest first, 5 a page, from this computer only (no server history
 * request, AC-48), with the way to the full record and to record one (`onAdd`). Read again when `revision` changes.
 */
export function TreatmentsSection({
  patientId,
  users,
  revision,
  page,
  onPageChange,
  onAdd,
  isPrimary,
}: {
  patientId: string;
  users: LocalUser[];
  revision: number;
  page: number;
  onPageChange: (page: number) => void;
  /** Absent when the role may not record treatments. */
  onAdd?: () => void;
  /** Whether "new treatment" is the page's main action. */
  isPrimary: boolean;
}) {
  const { t } = useTranslation();
  const { data, error } = usePatientData(
    // `revision`: read again after a treatment or payment is saved on this page.
    useCallback(async () => ({ patientId, revision, treatments: await listTreatments(patientId) }), [patientId, revision]),
  );
  const loaded = loadedFor(data, patientId);
  const userName = userNameIn(users);

  let body: ReactNode;
  if (error) body = <SectionError error={error} />;
  else if (!loaded) body = <LoadingLine />;
  else if (loaded.treatments.length === 0) body = <p className="text-sm text-muted-foreground">{t("patients.history.empty")}</p>;
  else {
    // Already newest first, as on the full record (list_treatments).
    const rows = loaded.treatments;
    const shownPage = clampPage(page, rows.length);
    const shown = pageRows(rows, shownPage);
    body = (
      <>
        <ul className={LIST_CLASS}>
          {shown.map((treatment) => (
            <TreatmentRow key={treatment.id} treatment={treatment} doctor={userName(treatment.performedBy)} />
          ))}
        </ul>
        {rows.length > PATIENT_PAGE_SIZE && (
          <ListPagination
            page={shownPage}
            pageSize={PATIENT_PAGE_SIZE}
            total={rows.length}
            shown={shown.length}
            onPageChange={onPageChange}
          />
        )}
      </>
    );
  }

  return (
    <Card size="sm">
      <SectionHeader
        icon={<HistoryIcon className="size-5 text-muted-foreground" />}
        title={t("treatments.title")}
        badge={<Badge variant="outline">{t("patients.records.treatments.thisClinic")}</Badge>}
        actions={
          <>
            <Button asChild variant="ghost" size="sm">
              <Link to="/patients/$patientId/treatments" params={{ patientId }}>
                <FileTextIcon data-icon="inline-start" />
                {t("patients.records.treatments.open")}
              </Link>
            </Button>
            {onAdd && (
              <Button variant={isPrimary ? "default" : "outline"} size="sm" onClick={onAdd}>
                <PlusIcon data-icon="inline-start" />
                {t("treatments.add")}
              </Button>
            )}
          </>
        }
      />
      <CardContent className="flex flex-col gap-3">{body}</CardContent>
    </Card>
  );
}

/** One treatment, as on the full record without its fee, recorder, computer, notes and controls (AC-52). */
function TreatmentRow({ treatment, doctor }: { treatment: Treatment; doctor: string | null }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const refusal = treatment.syncState === "rejected" ? typeRefusal(treatment.rejectedReason) : undefined;
  const doctorText = treatment.performedBy
    ? (doctor ?? t("treatments.performedByUnknown"))
    : t("treatments.performedByNone");
  return (
    <li className="flex flex-col gap-0.5 px-3 py-2">
      <div className={ROW_LINE_CLASS}>
        <TreatmentName treatment={treatment} />
        {treatment.tooth && <ToothBadge code={treatment.tooth} />}
        {/* Recorded before types existed and not on the server yet: it needs one to get there. */}
        {!treatment.treatmentTypeId && treatment.syncState !== "synced" && (
          <Badge variant="destructive">{t("treatments.needsType")}</Badge>
        )}
        <SyncBadge state={treatment.syncState} />
      </div>
      {refusal && <p className="text-xs/5 text-destructive">{t(refusal)}</p>}
      <div className={ROW_META_CLASS}>
        {formatDate(treatment.performedAt)} · {t("treatments.performedBy", { name: doctorText })}
      </div>
    </li>
  );
}

/**
 * The patient's account on this computer (D-017; financial data never leaves it, D-008): what they owe, and
 * their charges, payments and refunds as one list, 5 a page, with the way to the full record and, if the role
 * may record (`onPayment`, `onRefund`), to record a payment or a refund. Read again when `revision` changes.
 */
export function FinanceSection({
  patientId,
  revision,
  page,
  onPageChange,
  onPayment,
  onRefund,
  isPrimary,
}: {
  patientId: string;
  revision: number;
  page: number;
  onPageChange: (page: number) => void;
  /** Both absent when the role may not record payments. */
  onPayment?: () => void;
  onRefund?: () => void;
  /** Whether "record payment" is the page's main action. */
  isPrimary: boolean;
}) {
  const { t } = useTranslation();
  const { data, error } = usePatientData(
    // `revision`: read again after a treatment (with its fee) or a payment is saved on this page.
    useCallback(async () => {
      const [fees, payments] = await Promise.all([listTreatmentFees(patientId), listPayments(patientId)]);
      return { patientId, revision, fees, payments };
    }, [patientId, revision]),
  );
  const loaded = loadedFor(data, patientId);

  let body: ReactNode;
  if (error) body = <SectionError error={error} />;
  else if (!loaded) body = <LoadingLine />;
  else body = <FinanceBody fees={loaded.fees} payments={loaded.payments} page={page} onPageChange={onPageChange} />;

  return (
    <Card size="sm">
      <SectionHeader
        icon={<WalletIcon className="size-5 text-muted-foreground" />}
        title={t("patients.records.finance.sectionTitle")}
        note={t("payments.localOnly")}
        actions={
          <>
            <Button asChild variant="ghost" size="sm">
              <Link to="/patients/$patientId/finance" params={{ patientId }}>
                <FileTextIcon data-icon="inline-start" />
                {t("patients.records.finance.open")}
              </Link>
            </Button>
            {onRefund && (
              <Button variant="outline" size="sm" onClick={onRefund}>
                <Undo2Icon data-icon="inline-start" />
                {t("payments.addRefund")}
              </Button>
            )}
            {onPayment && (
              <Button variant={isPrimary ? "default" : "outline"} size="sm" onClick={onPayment}>
                <PlusIcon data-icon="inline-start" />
                {t("payments.add")}
              </Button>
            )}
          </>
        }
      />
      <CardContent className="flex flex-col gap-3">{body}</CardContent>
    </Card>
  );
}

function FinanceBody({
  fees,
  payments,
  page,
  onPageChange,
}: {
  fees: TreatmentFeeList;
  payments: PaymentList;
  page: number;
  onPageChange: (page: number) => void;
}) {
  const { t } = useTranslation();
  const entries = financeEntries(fees.fees, payments.payments);
  if (entries.length === 0) {
    return (
      <div className="flex flex-col gap-0.5 text-sm text-muted-foreground">
        <p>{t("debts.empty")}</p>
        <p>{t("payments.empty")}</p>
      </div>
    );
  }
  const shownPage = clampPage(page, entries.length);
  const shown = pageRows(entries, shownPage);
  return (
    <>
      <DebtBill fees={fees} payments={payments} />
      <ul className={LIST_CLASS}>
        {shown.map((entry) => (
          <FinanceRow key={entry.kind === "charge" ? `fee-${entry.fee.treatmentId}` : entry.payment.id} entry={entry} />
        ))}
      </ul>
      {entries.length > PATIENT_PAGE_SIZE && (
        <ListPagination
          page={shownPage}
          pageSize={PATIENT_PAGE_SIZE}
          total={entries.length}
          shown={shown.length}
          onPageChange={onPageChange}
        />
      )}
    </>
  );
}

/** The finance page's debt figures (AC-60) as a short bill: the parts, then what is left or the credit. Never cut (AC-72). */
function DebtBill({ fees, payments }: { fees: TreatmentFeeList; payments: PaymentList }) {
  const formatMoney = useFormatMoney();
  const { parts, result } = useDebtTotals()(fees, payments);
  return (
    <div className="overflow-hidden rounded-lg border">
      <dl className="flex flex-wrap gap-px bg-border">
        {parts.map((part) => (
          <div key={part.label} className="flex min-w-0 flex-[1_1_9rem] flex-col bg-card px-3 py-1.5">
            <dt className="text-xs/4.5 text-muted-foreground">{part.label}</dt>
            <dd className={cn("text-base font-semibold tabular-nums [overflow-wrap:anywhere]", part.className)}>
              {formatMoney(part.value)}
            </dd>
          </div>
        ))}
      </dl>
      <dl className="flex flex-wrap items-baseline justify-between gap-x-4 gap-y-0.5 border-t bg-muted/30 px-3 py-1.5">
        <dt className="text-sm font-semibold">{result.label}</dt>
        <dd className={cn("text-xl font-bold tabular-nums [overflow-wrap:anywhere]", result.className)}>
          {formatMoney(result.value)}
        </dd>
      </dl>
    </div>
  );
}

/** How each kind of entry is marked: its circle's icon and colours. */
const ENTRY_KINDS = {
  charge: { icon: ReceiptIcon, className: "bg-muted text-muted-foreground" },
  payment: { icon: ArrowDownLeftIcon, className: cn("bg-emerald-500/10", PAID_CLASS) },
  refund: { icon: ArrowUpRightIcon, className: "bg-destructive/10 text-destructive" },
} as const;

/** One entry, said in text (AC-63): no recorder, tracking code, notes or controls (AC-114). */
function FinanceRow({ entry }: { entry: FinanceEntry }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const kind = ENTRY_KINDS[entry.kind];
  const kindLabel = entry.kind === "charge" ? t("treatments.fields.fee") : t(`payments.kinds.${entry.kind}`);
  return (
    <li className="flex flex-wrap items-start gap-x-3 gap-y-0.5 px-3 py-2">
      <span
        className={cn("mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-full", kind.className)}
        title={kindLabel}
      >
        <kind.icon className="size-4" />
      </span>
      {entry.kind === "charge" ? (
        <>
          <div className="flex min-w-0 flex-[1_1_12rem] flex-col gap-0.5">
            <div className={ROW_LINE_CLASS}>
              <TreatmentName treatment={entry.fee} />
              {entry.fee.tooth && <ToothBadge code={entry.fee.tooth} />}
            </div>
            <div className={ROW_META_CLASS}>{formatDate(entry.fee.performedAt)}</div>
          </div>
          <DiscountedAmount
            before={entry.fee.amount}
            discount={entry.fee.discount}
            total={entry.fee.total}
            className="ms-auto text-sm/5.5 font-semibold"
          />
        </>
      ) : (
        <>
          <div className="flex min-w-0 flex-[1_1_12rem] flex-col gap-0.5">
            <div className={ROW_LINE_CLASS}>
              <span className="font-medium">{kindLabel}</span>
              <Badge variant="secondary">{t(`payments.methods.${entry.payment.method}`)}</Badge>
              {entry.payment.discount > 0 && (
                <Badge variant="outline">{t("currency.discountOf", { amount: formatMoney(entry.payment.discount) })}</Badge>
              )}
            </div>
            <div className={ROW_META_CLASS}>{formatDate(entry.payment.paidAt, { dateStyle: "medium", timeStyle: "short" })}</div>
          </div>
          <span
            className={cn("ms-auto text-sm/5.5 font-semibold tabular-nums", entry.kind === "refund" && OWED_CLASS)}
          >
            {formatMoney(entry.payment.amount)}
          </span>
        </>
      )}
    </li>
  );
}
