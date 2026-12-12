import { useCallback, useState } from "react";
import { getRouteApi } from "@tanstack/react-router";
import {
  ArrowDownLeftIcon,
  ArrowUpRightIcon,
  LoaderCircleIcon,
  PencilIcon,
  PlusIcon,
  ReceiptIcon,
  Trash2Icon,
  Undo2Icon,
  WalletIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { getPatient, listLocalUsers, listTreatments, type Treatment } from "@/lib/patients";
import { deletePayment, listPayments, type Payment, type PaymentKind, type PaymentList } from "@/lib/payments";
import { listTreatmentFees, type TreatmentFee, type TreatmentFeeList } from "@/lib/treatment-fees";
import { cn } from "@/lib/utils";
import { DiscountedAmount } from "@/components/discounted-amount";
import {
  canChangeFinancial,
  defaultPerformer,
  PATIENT_PAGE_CLASS,
  PatientBackLink,
  PatientPageStatus,
  PatientRecordHeader,
  TreatmentName,
  usePatientData,
  userNameIn,
} from "@/components/patient-parts";
import { PaymentDialog } from "@/components/payment-dialog";
import { TreatmentDialog } from "@/components/treatment-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

const financeRoute = getRouteApi("/app/patients/$patientId/finance");

/** What is open over the page. */
type Open =
  | { kind: "fee"; treatment: Treatment }
  | { kind: "payment"; paymentKind: PaymentKind; payment?: Payment }
  | { kind: "deletePayment"; payment: Payment };

/**
 * /patients/$patientId/finance: the patient's financial record, kept on this
 * computer only: their debts (treatment fees) and the payments received from
 * them and refunded to them, each with who recorded it.
 */
export function PatientFinancePage() {
  const { t } = useTranslation();
  const session = useSession();
  const { patientId } = financeRoute.useParams();
  const [open, setOpen] = useState<Open | null>(null);
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [patient, treatments, users, fees, payments] = await Promise.all([
        getPatient(patientId),
        listTreatments(patientId),
        listLocalUsers(),
        listTreatmentFees(patientId),
        listPayments(patientId),
      ]);
      return { patient, treatments, users, fees, payments };
    }, [patientId]),
  );

  if (!session) return null;
  if (error || !data?.patient) return <PatientPageStatus backTo={patientId} error={error} loading={!data} />;

  const { patient, treatments, users, fees, payments } = data;
  const name = `${patient.firstName} ${patient.lastName}`;
  const userName = userNameIn(users);
  const canChange = (recordedBy: string) => canChangeFinancial(session, recordedBy);
  const editedTreatment = open?.kind === "fee" ? open.treatment : undefined;
  const editedFee = editedTreatment && fees.fees.find((fee) => fee.treatmentId === editedTreatment.id);
  const close = () => setOpen(null);
  const saved = () => {
    close();
    void reload();
  };

  return (
    <div className={PATIENT_PAGE_CLASS}>
      <PatientBackLink patientId={patientId} />
      <PatientRecordHeader
        icon={<WalletIcon className="size-4 text-muted-foreground" />}
        title={t("patients.records.finance.title")}
        description={t("payments.localOnly")}
        patient={patient}
        actions={
          can(session, "finance.record") && (
            <>
              <Button variant="outline" onClick={() => setOpen({ kind: "payment", paymentKind: "refund" })}>
                <Undo2Icon data-icon="inline-start" />
                {t("payments.addRefund")}
              </Button>
              <Button onClick={() => setOpen({ kind: "payment", paymentKind: "payment" })}>
                <PlusIcon data-icon="inline-start" />
                {t("payments.add")}
              </Button>
            </>
          )
        }
      />

      <DebtsCard
        list={fees}
        received={payments.balance}
        userName={userName}
        onEdit={
          can(session, "treatments.edit")
            ? (fee) => {
                const treatment = treatments.find((candidate) => candidate.id === fee.treatmentId);
                if (treatment) setOpen({ kind: "fee", treatment });
              }
            : undefined
        }
      />

      <PaymentsCard
        list={payments}
        userName={userName}
        canChange={(payment) => canChange(payment.recordedBy)}
        onEdit={(payment) => setOpen({ kind: "payment", paymentKind: payment.kind, payment })}
        onDelete={(payment) => setOpen({ kind: "deletePayment", payment })}
      />

      <TreatmentDialog
        open={open?.kind === "fee"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        treatment={editedTreatment}
        fee={editedFee}
        canChangeFee={!editedFee || canChange(editedFee.recordedBy)}
        users={users}
        defaultPerformer={defaultPerformer(session, users)}
        onSaved={saved}
      />
      <PaymentDialog
        open={open?.kind === "payment"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        payment={open?.kind === "payment" ? open.payment : undefined}
        kind={open?.kind === "payment" ? open.paymentKind : "payment"}
        onSaved={saved}
      />
      <DeletePaymentDialog payment={open?.kind === "deletePayment" ? open.payment : null} onClose={close} onDeleted={saved} />
    </div>
  );
}

/** What the patient owes: each treatment's fee, and what is left after their net payments. */
function DebtsCard({
  list,
  received,
  userName,
  onEdit,
}: {
  list: TreatmentFeeList;
  /** Net received from the patient (payments less refunds). */
  received: number;
  userName: (id: string | null) => string | null;
  /** Absent when the role may not edit treatments, which their fees are part of. */
  onEdit?: (fee: TreatmentFee) => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const remaining = list.total - received;
  const totals = [
    { label: t("debts.totals.fees"), value: list.total, className: undefined },
    { label: t("payments.totals.balance"), value: received, className: "text-emerald-700 dark:text-emerald-400" },
    remaining < 0
      ? { label: t("debts.totals.credit"), value: -remaining, className: "text-emerald-700 dark:text-emerald-400" }
      : { label: t("debts.totals.remaining"), value: remaining, className: remaining > 0 ? "text-destructive" : undefined },
  ];

  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <ReceiptIcon className="size-4 text-muted-foreground" />
          {t("debts.title")}
        </CardTitle>
        <CardDescription>{t("debts.description")}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <dl className="grid grid-cols-3 divide-x rounded-lg border bg-muted/30 rtl:divide-x-reverse">
          {totals.map((total) => (
            <div key={total.label} className="flex min-w-0 flex-col gap-1 p-3">
              <dt className="text-xs text-muted-foreground">{total.label}</dt>
              <dd className={cn("truncate text-sm font-semibold tabular-nums sm:text-base", total.className)}>
                {formatMoney(total.value)}
              </dd>
            </div>
          ))}
        </dl>
        {list.fees.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("debts.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {list.fees.map((fee) => (
              <li key={fee.treatmentId} className="flex items-start gap-3 p-3 text-sm">
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <TreatmentName treatment={fee} />
                    {fee.tooth && <Badge variant="secondary">{t("treatments.toothLabel", { tooth: fee.tooth })}</Badge>}
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {formatDate(fee.performedAt)} ·{" "}
                    {t("payments.recordedBy", { name: userName(fee.recordedBy) ?? t("treatments.unknown") })}
                  </div>
                </div>
                <DiscountedAmount before={fee.amount} discount={fee.discount} total={fee.total} className="font-semibold" />
                {onEdit && (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={t("debts.edit")}
                    title={t("debts.edit")}
                    onClick={() => onEdit(fee)}
                  >
                    <PencilIcon />
                  </Button>
                )}
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

/** Payments received from the patient and refunds paid back, with the totals. */
function PaymentsCard({
  list,
  userName,
  canChange,
  onEdit,
  onDelete,
}: {
  list: PaymentList;
  userName: (id: string | null) => string | null;
  canChange: (payment: Payment) => boolean;
  onEdit: (payment: Payment) => void;
  onDelete: (payment: Payment) => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const totals = [
    { label: t("payments.totals.received"), value: list.received, className: "text-emerald-700 dark:text-emerald-400" },
    { label: t("payments.totals.refunded"), value: list.refunded, className: list.refunded ? "text-destructive" : undefined },
    { label: t("payments.totals.balance"), value: list.balance, className: undefined },
  ];

  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <WalletIcon className="size-4 text-muted-foreground" />
          {t("payments.title")}
        </CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <dl className="grid grid-cols-3 divide-x rounded-lg border bg-muted/30 rtl:divide-x-reverse">
          {totals.map((total) => (
            <div key={total.label} className="flex min-w-0 flex-col gap-1 p-3">
              <dt className="text-xs text-muted-foreground">{total.label}</dt>
              <dd className={cn("truncate text-sm font-semibold tabular-nums sm:text-base", total.className)}>
                {formatMoney(total.value)}
              </dd>
            </div>
          ))}
        </dl>
        {list.payments.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("payments.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {list.payments.map((payment) => (
              <PaymentRow
                key={payment.id}
                payment={payment}
                recorder={userName(payment.recordedBy)}
                canChange={canChange(payment)}
                onEdit={() => onEdit(payment)}
                onDelete={() => onDelete(payment)}
              />
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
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
  const refund = payment.kind === "refund";
  // A disabled button shows no tooltip, so the reason sits on a wrapper.
  const notAllowed = canChange ? undefined : t("payments.errors.notAllowed");
  return (
    <li className="flex items-start gap-3 p-3 text-sm">
      <span
        className={cn(
          "mt-0.5 flex size-8 shrink-0 items-center justify-center rounded-full",
          refund ? "bg-destructive/10 text-destructive" : "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400",
        )}
        title={t(`payments.kinds.${payment.kind}`)}
      >
        {refund ? <ArrowUpRightIcon className="size-4" /> : <ArrowDownLeftIcon className="size-4" />}
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className={cn("font-semibold tabular-nums", refund && "text-destructive")}>
            {formatMoney(payment.amount)}
          </span>
          <Badge variant="secondary">{t(`payments.methods.${payment.method}`)}</Badge>
          {refund && <Badge variant="outline">{t("payments.kinds.refund")}</Badge>}
        </div>
        <div className="text-xs text-muted-foreground">
          {formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" })}
          {" · "}
          {t("payments.recordedBy", { name: recorder ?? t("treatments.unknown") })}
        </div>
        {payment.reference && (
          <div className="text-xs text-muted-foreground">
            {t("payments.fields.reference")}:{" "}
            <span dir="ltr" className="font-mono">
              {payment.reference}
            </span>
          </div>
        )}
        {payment.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{payment.notes}</p>}
      </div>
      <span title={notAllowed}>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("payments.edit")}
          title={canChange ? t("payments.edit") : undefined}
          disabled={!canChange}
          onClick={onEdit}
        >
          <PencilIcon />
        </Button>
      </span>
      <span title={notAllowed}>
        <Button
          variant="ghost"
          size="icon-sm"
          className="text-destructive"
          aria-label={t("payments.delete")}
          title={canChange ? t("payments.delete") : undefined}
          disabled={!canChange}
          onClick={onDelete}
        >
          <Trash2Icon />
        </Button>
      </span>
    </li>
  );
}

/** Asks before deleting a payment or refund for good. */
function DeletePaymentDialog({
  payment,
  onClose,
  onDeleted,
}: {
  payment: Payment | null;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function confirm() {
    if (!payment) return;
    setDeleting(true);
    setError(null);
    try {
      await deletePayment(payment.id);
      onDeleted();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setDeleting(false);
    }
  }

  return (
    <Dialog
      open={payment !== null}
      onOpenChange={(next) => {
        if (next || deleting) return;
        setError(null);
        onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>
            {payment?.kind === "refund" ? t("payments.deleteDialog.refundTitle") : t("payments.deleteDialog.title")}
          </DialogTitle>
          <DialogDescription>
            {payment &&
              t("payments.deleteDialog.description", {
                amount: formatMoney(payment.amount),
                date: formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" }),
              })}
          </DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={deleting}>
            {t("patients.dialog.cancel")}
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={deleting}>
            {deleting ? <LoaderCircleIcon className="animate-spin" /> : <Trash2Icon data-icon="inline-start" />}
            {deleting ? t("payments.deleteDialog.working") : t("payments.deleteDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
