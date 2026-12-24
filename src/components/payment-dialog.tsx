import { useEffect, useState } from "react";
import { Controller, useForm, useWatch } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { ArrowDownLeftIcon, ArrowUpRightIcon, ClockIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { patientPaymentSchema, type PatientPaymentFormValues, type PatientPaymentValues } from "@/auth/schemas";
import { atLocalTime, localIsoDate, localTimeOfDay } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { listPayments, PAYMENT_METHODS, savePayment, type Payment, type PaymentKind, type PaymentMethod } from "@/lib/payments";
import { DateField } from "@/components/date-field";
import { FormField } from "@/components/form-field";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";

/** What the assistant's card already knows of a new payment; what it does not know stays empty. */
export interface PaymentStart {
  amount: number | null;
  method: PaymentMethod | null;
  /** The field to begin with. With "date" the date is empty: it was another day. */
  focus: "amount" | "discount" | "date";
}

/**
 * Records money received from a patient or paid back to them (a refund), or
 * edits one (`payment`). A payment may come with a discount, up to what the patient
 * still owes after it. The date and time start at now and can be changed.
 * Saved on this computer only. Opened from the patient page.
 */
export function PaymentDialog({
  open,
  onOpenChange,
  patientId,
  patientName,
  payment,
  kind,
  start,
  onSaved,
  onRestoreFocus,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patientId: string;
  patientName: string;
  payment?: Payment;
  /** What a new one starts as. */
  kind: PaymentKind;
  start?: PaymentStart;
  onSaved: (saved: Payment) => void;
  /** Called when the dialog closed, to put the focus back. */
  onRestoreFocus?: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg"
        onOpenAutoFocus={(event) => {
          // Only when the amount did not take the focus itself.
          if (!start) return;
          event.preventDefault();
          document.getElementById(start.focus === "date" ? "payment-date-day" : `payment-${start.focus}`)?.focus();
        }}
        onCloseAutoFocus={onRestoreFocus}
      >
        {/* A new form each time the dialog opens, so a new one starts at the current time. */}
        {open && (
          <PaymentForm
            patientId={patientId}
            patientName={patientName}
            payment={payment}
            kind={kind}
            start={start}
            onSaved={onSaved}
            onCancel={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

/** How much `payment` lowers its patient's debt. */
function settledBy(payment: Payment) {
  return payment.kind === "refund" ? -payment.amount : payment.amount + payment.discount;
}

function PaymentForm({
  patientId,
  patientName,
  payment,
  kind,
  start,
  onSaved,
  onCancel,
}: {
  patientId: string;
  patientName: string;
  payment?: Payment;
  kind: PaymentKind;
  start?: PaymentStart;
  onSaved: (saved: Payment) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const [error, setError] = useState<RustMessage | null>(null);
  const [now] = useState(() => Date.now());
  // What the patient owes without this payment; null until read.
  const [owed, setOwed] = useState<number | null>(null);
  const paidAt = payment?.paidAt ?? now;
  const {
    register,
    handleSubmit,
    control,
    setValue,
    formState: { errors, isSubmitting },
  } = useForm<PatientPaymentFormValues, unknown, PatientPaymentValues>({
    resolver: zodResolver(patientPaymentSchema(owed ?? Infinity)),
    defaultValues: {
      kind: payment?.kind ?? kind,
      paidOn: start?.focus === "date" ? "" : localIsoDate(paidAt),
      paidTime: localTimeOfDay(paidAt),
      amount: payment?.amount ?? start?.amount ?? null,
      discount: payment?.discount || null,
      // "" is an unpicked method, which the schema refuses.
      method: payment?.method ?? (start ? (start.method ?? ("" as PaymentMethod)) : "cash"),
      reference: payment?.reference ?? "",
      notes: payment?.notes ?? "",
    },
  });
  const [currentKind, typedAmount, typedDiscount] = useWatch({ control, name: ["kind", "amount", "discount"] });
  const refund = currentKind === "refund";
  const settled = (typedAmount ?? 0) + (typedDiscount ?? 0);

  useEffect(() => {
    let current = true;
    listPayments(patientId).then(
      (list) => current && setOwed(list.debt + (payment ? settledBy(payment) : 0)),
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [patientId, payment]);

  // `values` are already checked and trimmed by the schema.
  async function submit(values: PatientPaymentValues) {
    setError(null);
    try {
      const at = atLocalTime(values.paidOn!, values.paidTime);
      const saved = await savePayment(
        {
          patientId,
          kind: values.kind,
          amount: values.amount!,
          discount: values.kind === "refund" ? 0 : (values.discount ?? 0),
          method: values.method,
          // An unchanged minute keeps the seconds it was saved with.
          paidAt: payment && Math.floor(payment.paidAt / 60_000) * 60_000 === at ? payment.paidAt : at,
          reference: values.reference,
          notes: values.notes,
        },
        payment?.id,
      );
      onSaved(saved);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  const methods = PAYMENT_METHODS.map((method) => ({ value: method, label: t(`payments.methods.${method}`) }));
  const title = payment
    ? refund
      ? t("payments.dialog.editRefundTitle")
      : t("payments.dialog.editTitle")
    : refund
      ? t("payments.dialog.refundTitle")
      : t("payments.dialog.addTitle");

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{title}</DialogTitle>
        <DialogDescription>{patientName}</DialogDescription>
      </DialogHeader>

      <Controller
        control={control}
        name="kind"
        render={({ field }) => (
          <Tabs value={field.value} onValueChange={(value) => field.onChange(value as PaymentKind)}>
            <TabsList className="w-full">
              <TabsTrigger value="payment">
                <ArrowDownLeftIcon className="text-emerald-700 dark:text-emerald-400" />
                {t("payments.kinds.payment")}
              </TabsTrigger>
              <TabsTrigger value="refund">
                <ArrowUpRightIcon className="text-destructive" />
                {t("payments.kinds.refund")}
              </TabsTrigger>
            </TabsList>
          </Tabs>
        )}
      />
      {refund && <p className="-mt-2 text-xs text-muted-foreground">{t("payments.hints.refund")}</p>}

      <div className="flex flex-col gap-1.5">
        <Label htmlFor="payment-amount" className="mb-1">
          {refund ? t("payments.fields.refundAmount") : t("payments.fields.amount")}
        </Label>
        <Controller
          control={control}
          name="amount"
          render={({ field, fieldState }) => (
            <MoneyInput
              id="payment-amount"
              ref={field.ref}
              autoFocus={!start || start.focus === "amount"}
              aria-invalid={!!fieldState.error}
              aria-describedby={fieldState.error ? "payment-amount-error" : undefined}
              value={field.value}
              onChange={field.onChange}
            />
          )}
        />
        {errors.amount && (
          <p id="payment-amount-error" className="text-xs text-destructive">
            {fieldError(errors.amount)}
          </p>
        )}
      </div>

      {!refund && (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="payment-discount" className="mb-1">
            {t("payments.fields.discount")}
          </Label>
          <Controller
            control={control}
            name="discount"
            render={({ field, fieldState }) => (
              <MoneyInput
                id="payment-discount"
                ref={field.ref}
                aria-invalid={!!fieldState.error}
                aria-describedby="payment-discount-note"
                value={field.value}
                onChange={field.onChange}
              />
            )}
          />
          <p id="payment-discount-note" className={errors.discount ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
            {errors.discount
              ? fieldError(errors.discount)
              : owed !== null &&
                (typedDiscount && settled <= owed
                  ? t("payments.hints.remaining", { amount: formatMoney(owed - settled) })
                  : t("payments.hints.discount", { debt: formatMoney(Math.max(owed, 0)) }))}
          </p>
        </div>
      )}

      <Controller
        control={control}
        name="paidOn"
        render={({ field, fieldState }) => (
          <DateField
            id="payment-date"
            label={refund ? t("payments.fields.refundedOn") : t("payments.fields.paidOn")}
            error={fieldError(fieldState.error)}
            value={field.value}
            onChange={field.onChange}
          />
        )}
      />

      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="payment-time" className="mb-1">
            {t("payments.fields.time")}
          </Label>
          <div className="flex items-center gap-1">
            <Input
              id="payment-time"
              type="time"
              dir="ltr"
              className="min-w-0 flex-1 rtl:text-end"
              aria-invalid={!!errors.paidTime}
              aria-describedby={errors.paidTime ? "payment-time-error" : undefined}
              {...register("paidTime")}
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="shrink-0 text-muted-foreground"
              aria-label={t("payments.now")}
              title={t("payments.now")}
              onClick={() => {
                const at = Date.now();
                setValue("paidOn", localIsoDate(at), { shouldValidate: true });
                setValue("paidTime", localTimeOfDay(at), { shouldValidate: true });
              }}
            >
              <ClockIcon />
            </Button>
          </div>
          {errors.paidTime && (
            <p id="payment-time-error" className="text-xs text-destructive">
              {fieldError(errors.paidTime)}
            </p>
          )}
        </div>
        <Controller
          control={control}
          name="method"
          render={({ field }) => (
            <SelectField
              id="payment-method"
              label={t("payments.fields.method")}
              placeholder={t("payments.fields.method")}
              error={fieldError(errors.method)}
              options={methods}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
      </div>

      <FormField
        id="payment-reference"
        label={t("payments.fields.reference")}
        hint={t("payments.hints.reference")}
        error={fieldError(errors.reference)}
        maxLength={80}
        latin
        {...register("reference")}
      />
      <TextareaField
        id="payment-notes"
        label={t("payments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={1000}
        rows={2}
        {...register("notes")}
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel} disabled={isSubmitting}>
          {t("patients.dialog.cancel")}
        </Button>
        <Button type="submit" disabled={isSubmitting}>
          {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
          {isSubmitting ? t("patients.dialog.saving") : t("patients.dialog.save")}
        </Button>
      </DialogFooter>
    </form>
  );
}
