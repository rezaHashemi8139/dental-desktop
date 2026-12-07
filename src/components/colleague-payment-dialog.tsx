import { useState } from "react";
import { Controller, FormProvider, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { colleaguePaymentSchema, type ColleaguePaymentFormValues, type ColleaguePaymentValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import {
  COLLEAGUE_PAYMENT_KINDS,
  saveColleaguePayment,
  type ColleaguePayment,
} from "@/lib/colleague-payments";
import { fieldError } from "@/lib/form";
import type { LocalUser } from "@/lib/patients";
import { moneyMovementDefaults, paidAtOf, PaymentFields } from "@/components/payment-fields";
import { SelectField } from "@/components/select-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

interface ColleaguePaymentFormProps {
  payment?: ColleaguePayment;
  /** Who may be paid: the users of this computer. */
  users: LocalUser[];
  /** The colleague a new payment starts with, if any. */
  userId?: string;
  onSaved: () => void;
}

/**
 * Records a payment to a colleague, or edits one (`payment`): who was paid, what
 * for, and how. Saved on this computer only.
 */
export function ColleaguePaymentDialog({
  open,
  onOpenChange,
  ...props
}: ColleaguePaymentFormProps & { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens, so a new one starts at the current time. */}
        {open && <ColleaguePaymentForm {...props} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function ColleaguePaymentForm({
  payment,
  users,
  userId,
  onSaved,
  onCancel,
}: ColleaguePaymentFormProps & { onCancel: () => void }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [now] = useState(() => Date.now());
  const form = useForm<ColleaguePaymentFormValues, unknown, ColleaguePaymentValues>({
    resolver: zodResolver(colleaguePaymentSchema),
    defaultValues: {
      ...moneyMovementDefaults(payment?.paidAt ?? now),
      amount: payment?.amount ?? null,
      method: payment?.method ?? "accountTransfer",
      reference: payment?.reference ?? "",
      notes: payment?.notes ?? "",
      userId: payment?.userId ?? userId ?? "",
      kind: payment?.kind ?? "salary",
    },
  });
  const {
    control,
    handleSubmit,
    formState: { isSubmitting },
  } = form;

  async function submit(values: ColleaguePaymentValues) {
    setError(null);
    try {
      await saveColleaguePayment(
        {
          userId: values.userId,
          kind: values.kind,
          amount: values.amount!,
          method: values.method,
          paidAt: paidAtOf(values, payment?.paidAt),
          reference: values.reference,
          notes: values.notes,
        },
        payment?.id,
      );
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  const userOptions = users.map((user) => ({ value: user.id, label: user.fullName || user.username }));
  const kindOptions = COLLEAGUE_PAYMENT_KINDS.map((kind) => ({ value: kind, label: t(`colleaguePayments.kinds.${kind}`) }));

  return (
    <FormProvider {...form}>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
        <DialogHeader>
          <DialogTitle>{payment ? t("colleaguePayments.dialog.editTitle") : t("colleaguePayments.dialog.addTitle")}</DialogTitle>
          <DialogDescription>{t("payments.localOnly")}</DialogDescription>
        </DialogHeader>

        <div className="grid gap-4 sm:grid-cols-2">
          <Controller
            control={control}
            name="userId"
            render={({ field, fieldState }) => (
              <SelectField
                id="colleague-payment-user"
                label={t("colleaguePayments.fields.colleague")}
                placeholder={t("colleaguePayments.fields.pickColleague")}
                error={fieldError(fieldState.error)}
                options={userOptions}
                value={field.value}
                onValueChange={field.onChange}
                triggerRef={field.ref}
              />
            )}
          />
          <Controller
            control={control}
            name="kind"
            render={({ field, fieldState }) => (
              <SelectField
                id="colleague-payment-kind"
                label={t("colleaguePayments.fields.kind")}
                placeholder={t("colleaguePayments.fields.kind")}
                error={fieldError(fieldState.error)}
                options={kindOptions}
                value={field.value}
                onValueChange={field.onChange}
                triggerRef={field.ref}
              />
            )}
          />
        </div>

        <PaymentFields
          id="colleague-payment"
          amountLabel={t("expenses.fields.amount")}
          paidOnLabel={t("expenses.fields.paidOn")}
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
    </FormProvider>
  );
}
