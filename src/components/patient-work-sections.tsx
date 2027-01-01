import { useCallback, useState, type ReactNode } from "react";
import {
  ArrowDownLeftIcon,
  ArrowUpRightIcon,
  Building2Icon,
  CalendarClockIcon,
  HistoryIcon,
  PencilIcon,
  PlusIcon,
  ReceiptIcon,
  Trash2Icon,
  Undo2Icon,
  WalletIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { translateMessage, type RustMessage } from "@/i18n/message";
import { useAppointments } from "@/lib/appointments";
import { usePageSize } from "@/lib/page-size";
import { financeEntries, clampPage, pageRows, PATIENT_PAGE_SIZE } from "@/lib/patient-page";
import { listTreatments, type LocalUser, type Treatment } from "@/lib/patients";
import { listPayments, type Payment, type PaymentList } from "@/lib/payments";
import { listTreatmentFees, type TreatmentFee, type TreatmentFeeList } from "@/lib/treatment-fees";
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
 * The work sections of the patient page (D-012, D-017): appointments, the treatment record of this clinic and the
 * patient's financial record, each with its own actions in its header. Treatments and finance are read here, each only
 * when the section is shown (that is, with its permission) and apart from the patient, so a refusal or an error
 * stays in its section (SEC-F-018). Their data lives in component state only.
 */

const ROW_LINE_CLASS = "flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[13px]/5.5 [overflow-wrap:anywhere]";
const ROW_META_CLASS = "text-xs/5 text-muted-foreground";
const ROW_NOTES_CLASS = cn(ROW_META_CLASS, "whitespace-pre-wrap [overflow-wrap:anywhere]");
/** A row's amount and actions, at its end. */
const ROW_END_CLASS = "ms-auto flex items-center gap-1";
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

/** What a record's row is changed with: an icon, disabled with the `reason` on hover if the user may not. */
function RowAction({
  icon: Icon,
  label,
  reason,
  className,
  onClick,
}: {
  icon: LucideIcon;
  label: string;
  reason?: string;
  className?: string;
  onClick: () => void;
}) {
  return (
    // A disabled button shows no tooltip, so the text sits on a wrapper.
    <span title={reason ?? label}>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={label}
        disabled={reason !== undefined}
        className={className}
        onClick={onClick}
      >
        <Icon />
      </Button>
    </span>
  );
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
    <Card size="sm" data-guide={t("guide.patient.appointments")} data-guide-title={t("appointments.title")}>
      <SectionHeader
        icon={<CalendarClockIcon className="size-5 text-muted-foreground" />}
        title={t("appointments.title")}
        note={t("appointments.patientDescription")}
        actions={
          onAdd && (
            <Button variant="outline" size="sm" onClick={onAdd} data-guide={t("guide.patient.addAppointment")}>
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
 * The patient's treatment record in this clinic, newest first, a page at a time, from this computer only (no server history
 * request, AC-48), with the ways the role allows to change it and to see other clinics' treatments. Read again when
 * `revision` changes.
 */
export function TreatmentsSection({
  patientId,
  users,
  revision,
  page,
  onPageChange,
  withFees,
  onAdd,
  onEdit,
  onDelete,
  onOtherClinics,
  isPrimary,
}: {
  patientId: string;
  users: LocalUser[];
  revision: number;
  page: number;
  onPageChange: (page: number) => void;
  /** Whether the role may see fees. */
  withFees: boolean;
  /** Each absent when the role may not do it. */
  onAdd?: () => void;
  onEdit?: (treatment: Treatment, fee?: TreatmentFee) => void;
  onDelete?: (treatment: Treatment) => void;
  onOtherClinics?: () => void;
  /** Whether "new treatment" is the page's main action. */
  isPrimary: boolean;
}) {
  const { t } = useTranslation();
  const [pageSize, setPageSize] = usePageSize("patientTreatments");
  const { data, error } = usePatientData(
    // `revision`: read again after a treatment or payment is saved on this page.
    useCallback(async () => {
      const [treatments, fees] = await Promise.all([
        listTreatments(patientId),
        withFees ? listTreatmentFees(patientId) : null,
      ]);
      return { patientId, revision, treatments, fees: fees?.fees ?? [] };
    }, [patientId, revision, withFees]),
  );
  const loaded = loadedFor(data, patientId);
  const userName = userNameIn(users);

  let body: ReactNode;
  if (error) body = <SectionError error={error} />;
  else if (!loaded) body = <LoadingLine />;
  else if (loaded.treatments.length === 0) body = <p className="text-sm text-muted-foreground">{t("patients.history.empty")}</p>;
  else {
    // Already newest first (list_treatments).
    const rows = loaded.treatments;
    const shownPage = clampPage(page, rows.length, pageSize);
    const shown = pageRows(rows, shownPage, pageSize);
    body = (
      <>
        <ul className={LIST_CLASS}>
          {shown.map((treatment) => {
            const fee = loaded.fees.find((candidate) => candidate.treatmentId === treatment.id);
            return (
              <TreatmentRow
                key={treatment.id}
                treatment={treatment}
                fee={fee}
                doctor={userName(treatment.performedBy)}
                recorder={userName(treatment.recordedBy)}
                onEdit={onEdit && (() => onEdit(treatment, fee))}
                onDelete={onDelete && (() => onDelete(treatment))}
              />
            );
          })}
        </ul>
        {rows.length > PATIENT_PAGE_SIZE && (
          <ListPagination
            page={shownPage}
            pageSize={pageSize}
            total={rows.length}
            shown={shown.length}
            onPageChange={onPageChange}
            onPageSizeChange={setPageSize}
          />
        )}
      </>
    );
  }

  return (
    <Card size="sm" data-guide={t("guide.patient.treatments")} data-guide-title={t("patients.records.treatments.title")}>
      <SectionHeader
        icon={<HistoryIcon className="size-5 text-muted-foreground" />}
        title={t("patients.records.treatments.title")}
        badge={<Badge variant="outline">{t("patients.records.treatments.thisClinic")}</Badge>}
        actions={
          <>
            {onOtherClinics && (
              <Button variant="ghost" size="sm" onClick={onOtherClinics} data-guide={t("guide.patient.otherClinics")}>
                <Building2Icon data-icon="inline-start" />
                {t("patients.history.otherClinics")}
              </Button>
            )}
            {onAdd && (
              <Button variant={isPrimary ? "default" : "outline"} size="sm" onClick={onAdd} data-guide={t("guide.patient.addTreatment")}>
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

function TreatmentRow({
  treatment,
  fee,
  doctor,
  recorder,
  onEdit,
  onDelete,
}: {
  treatment: Treatment;
  fee?: TreatmentFee;
  /** The treating doctor and who recorded it, if they logged in on this computer. */
  doctor: string | null;
  recorder: string | null;
  onEdit?: () => void;
  onDelete?: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const refusal = treatment.syncState === "rejected" ? typeRefusal(treatment.rejectedReason) : undefined;
  const doctorText = treatment.performedBy
    ? (doctor ?? t("treatments.performedByUnknown"))
    : t("treatments.performedByNone");
  return (
    <li className="flex flex-wrap items-start gap-x-3 gap-y-0.5 px-3 py-2">
      <div className="flex min-w-0 flex-[1_1_12rem] flex-col gap-0.5">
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
        <div className={ROW_META_CLASS}>
          {t("treatments.recordedBy", { name: recorder ?? t("treatments.unknown") })} ·{" "}
          {t("treatments.computer", { name: treatment.recordedInstallationName || t("treatments.unknown") })}
        </div>
        {treatment.notes && <p className={ROW_NOTES_CLASS}>{treatment.notes}</p>}
      </div>
      <div className={ROW_END_CLASS}>
        {fee && (
          <span title={t("treatments.fields.fee")}>
            <DiscountedAmount before={fee.amount} discount={fee.discount} total={fee.total} className="text-sm/5.5 font-semibold" />
          </span>
        )}
        {onEdit && <RowAction icon={PencilIcon} label={t("treatments.edit")} onClick={onEdit} />}
        {onDelete && (
          <RowAction icon={Trash2Icon} label={t("treatments.delete")} className="text-destructive" onClick={onDelete} />
        )}
      </div>
    </li>
  );
}

/** How the entries of the financial record are changed. */
interface FinanceChanges {
  /** Absent when the role may not edit treatments, which their fees are part of. */
  onEditFee?: (treatment: Treatment, fee: TreatmentFee) => void;
  canChangePayment: (payment: Payment) => boolean;
  onEditPayment: (payment: Payment) => void;
  onDeletePayment: (payment: Payment) => void;
}

/**
 * The patient's account on this computer (D-017; financial data never leaves it, D-008): what they owe, and
 * their charges, payments and refunds as one list, a page at a time, with the ways the role allows to record and change
 * them. Read again when `revision` changes.
 */
export function FinanceSection({
  patientId,
  users,
  revision,
  page,
  onPageChange,
  onPayment,
  onRefund,
  isPrimary,
  ...changes
}: {
  patientId: string;
  users: LocalUser[];
  revision: number;
  page: number;
  onPageChange: (page: number) => void;
  /** Both absent when the role may not record payments. */
  onPayment?: () => void;
  onRefund?: () => void;
  /** Whether "record payment" is the page's main action. */
  isPrimary: boolean;
} & FinanceChanges) {
  const { t } = useTranslation();
  const canEditFees = changes.onEditFee !== undefined;
  const { data, error } = usePatientData(
    // `revision`: read again after a treatment (with its fee) or a payment is saved on this page.
    useCallback(async () => {
      const [fees, payments, treatments] = await Promise.all([
        listTreatmentFees(patientId),
        listPayments(patientId),
        // A fee is changed with its treatment.
        canEditFees ? listTreatments(patientId) : [],
      ]);
      return { patientId, revision, fees, payments, treatments };
    }, [patientId, revision, canEditFees]),
  );
  const loaded = loadedFor(data, patientId);

  let body: ReactNode;
  if (error) body = <SectionError error={error} />;
  else if (!loaded) body = <LoadingLine />;
  else
    body = (
      <FinanceBody
        fees={loaded.fees}
        payments={loaded.payments}
        treatments={loaded.treatments}
        userName={userNameIn(users)}
        page={page}
        onPageChange={onPageChange}
        {...changes}
      />
    );

  return (
    <Card size="sm" data-guide={t("guide.patient.finance")} data-guide-title={t("patients.records.finance.title")}>
      <SectionHeader
        icon={<WalletIcon className="size-5 text-muted-foreground" />}
        title={t("patients.records.finance.title")}
        note={t("payments.localOnly")}
        actions={
          <>
            {onRefund && (
              <Button variant="outline" size="sm" onClick={onRefund} data-guide={t("guide.patient.refund")}>
                <Undo2Icon data-icon="inline-start" />
                {t("payments.addRefund")}
              </Button>
            )}
            {onPayment && (
              <Button variant={isPrimary ? "default" : "outline"} size="sm" onClick={onPayment} data-guide={t("guide.patient.payment")}>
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
  treatments,
  userName,
  page,
  onPageChange,
  onEditFee,
  canChangePayment,
  onEditPayment,
  onDeletePayment,
}: {
  fees: TreatmentFeeList;
  payments: PaymentList;
  treatments: Treatment[];
  userName: (id: string | null) => string | null;
  page: number;
  onPageChange: (page: number) => void;
} & FinanceChanges) {
  const { t } = useTranslation();
  const [pageSize, setPageSize] = usePageSize("patientFinance");
  const entries = financeEntries(fees.fees, payments.payments);
  if (entries.length === 0) {
    return (
      <div className="flex flex-col gap-0.5 text-sm text-muted-foreground">
        <p>{t("debts.empty")}</p>
        <p>{t("payments.empty")}</p>
      </div>
    );
  }
  const shownPage = clampPage(page, entries.length, pageSize);
  const shown = pageRows(entries, shownPage, pageSize);
  return (
    <>
      <DebtBill fees={fees} payments={payments} />
      <ul className={LIST_CLASS}>
        {shown.map((entry) => {
          if (entry.kind === "charge") {
            const { fee } = entry;
            const treatment = treatments.find((candidate) => candidate.id === fee.treatmentId);
            return (
              <ChargeRow
                key={`fee-${fee.treatmentId}`}
                fee={fee}
                recorder={userName(fee.recordedBy)}
                onEdit={onEditFee && treatment && (() => onEditFee(treatment, fee))}
              />
            );
          }
          const { payment } = entry;
          return (
            <PaymentRow
              key={payment.id}
              payment={payment}
              recorder={userName(payment.recordedBy)}
              canChange={canChangePayment(payment)}
              onEdit={() => onEditPayment(payment)}
              onDelete={() => onDeletePayment(payment)}
            />
          );
        })}
      </ul>
      {entries.length > PATIENT_PAGE_SIZE && (
        <ListPagination
          page={shownPage}
          pageSize={pageSize}
          total={entries.length}
          shown={shown.length}
          onPageChange={onPageChange}
          onPageSizeChange={setPageSize}
        />
      )}
    </>
  );
}

/** The debt figures (AC-60) as a short bill: the parts, then what is left or the credit. Never cut (AC-72). */
function DebtBill({ fees, payments }: { fees: TreatmentFeeList; payments: PaymentList }) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const { parts, result } = useDebtTotals()(fees, payments);
  return (
    <div className="overflow-hidden rounded-lg border" data-guide={t("guide.patient.debt")} data-guide-title={t("debts.totals.remaining")}>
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

/** One entry, said in text (AC-63): what it is, when and by whom, its amount and its actions. */
function FinanceRow({
  kind,
  label,
  children,
  end,
}: {
  kind: keyof typeof ENTRY_KINDS;
  label: string;
  children: ReactNode;
  end: ReactNode;
}) {
  const { icon: Icon, className } = ENTRY_KINDS[kind];
  return (
    <li className="flex flex-wrap items-start gap-x-3 gap-y-0.5 px-3 py-2">
      <span className={cn("mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-full", className)} title={label}>
        <Icon className="size-4" />
      </span>
      <div className="flex min-w-0 flex-[1_1_12rem] flex-col gap-0.5">{children}</div>
      <div className={ROW_END_CLASS}>{end}</div>
    </li>
  );
}

function ChargeRow({ fee, recorder, onEdit }: { fee: TreatmentFee; recorder: string | null; onEdit?: () => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <FinanceRow
      kind="charge"
      label={t("treatments.fields.fee")}
      end={
        <>
          <DiscountedAmount before={fee.amount} discount={fee.discount} total={fee.total} className="text-sm/5.5 font-semibold" />
          {onEdit && <RowAction icon={PencilIcon} label={t("debts.edit")} onClick={onEdit} />}
        </>
      }
    >
      <div className={ROW_LINE_CLASS}>
        <TreatmentName treatment={fee} />
        {fee.tooth && <ToothBadge code={fee.tooth} />}
      </div>
      <div className={ROW_META_CLASS}>
        {formatDate(fee.performedAt)} · {t("payments.recordedBy", { name: recorder ?? t("treatments.unknown") })}
      </div>
    </FinanceRow>
  );
}

function PaymentRow({
  payment,
  recorder,
  canChange,
  onEdit,
  onDelete,
}: {
  payment: Payment;
  recorder: string | null;
  canChange: boolean;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const label = t(`payments.kinds.${payment.kind}`);
  const reason = canChange ? undefined : t("payments.errors.notAllowed");
  return (
    <FinanceRow
      kind={payment.kind}
      label={label}
      end={
        <>
          <span className={cn("text-sm/5.5 font-semibold tabular-nums", payment.kind === "refund" && OWED_CLASS)}>
            {formatMoney(payment.amount)}
          </span>
          <RowAction icon={PencilIcon} label={t("payments.edit")} reason={reason} onClick={onEdit} />
          <RowAction
            icon={Trash2Icon}
            label={t("payments.delete")}
            reason={reason}
            className="text-destructive"
            onClick={onDelete}
          />
        </>
      }
    >
      <div className={ROW_LINE_CLASS}>
        <span className="font-medium">{label}</span>
        <Badge variant="secondary">{t(`payments.methods.${payment.method}`)}</Badge>
        {payment.discount > 0 && (
          <Badge variant="outline">{t("currency.discountOf", { amount: formatMoney(payment.discount) })}</Badge>
        )}
      </div>
      <div className={ROW_META_CLASS}>
        {formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" })} ·{" "}
        {t("payments.recordedBy", { name: recorder ?? t("treatments.unknown") })}
      </div>
      {payment.reference && (
        <div className={ROW_META_CLASS}>
          {t("payments.fields.reference")}:{" "}
          <span dir="ltr" className="font-mono">
            {payment.reference}
          </span>
        </div>
      )}
      {payment.notes && <p className={ROW_NOTES_CLASS}>{payment.notes}</p>}
    </FinanceRow>
  );
}
