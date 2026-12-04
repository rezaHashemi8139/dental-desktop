import { useState } from "react";
import { FormProvider, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { moneyMovementSchema, type MoneyMovementFormValues, type MoneyMovementValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { saveInvoicePayment, type Invoice, type InvoicePayment } from "@/lib/invoices";
import { moneyMovementDefaults, paidAtOf, PaymentFields } from "@/components/payment-fields";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

interface InvoicePaymentFormProps {
  invoice: Invoice;
  payment?: InvoicePayment;
  onSaved: () => void;
}

/**
 * Records a payment of a supplier's invoice, or edits one (`payment`). A new one
 * starts at what is still owed; the payments may not total more than the invoice.
 * Saved on this computer only.
 */
export function InvoicePaymentDialog({
  open,
  onOpenChange,
  ...props
}: InvoicePaymentFormProps & { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {open && <InvoicePaymentForm {...props} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function InvoicePaymentForm({ invoice, payment, onSaved, onCancel }: InvoicePaymentFormProps & { onCancel: () => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const [error, setError] = useState<RustMessage | null>(null);
  const [now] = useState(() => Date.now());
  const form = useForm<MoneyMovementFormValues, unknown, MoneyMovementValues>({
    resolver: zodResolver(moneyMovementSchema),
    defaultValues: {
      ...moneyMovementDefaults(payment?.paidAt ?? now),
      amount: payment?.amount ?? (invoice.remaining > 0 ? invoice.remaining : null),
      method: payment?.method ?? "cash",
      reference: payment?.reference ?? "",
      notes: payment?.notes ?? "",
    },
  });
  const {
    handleSubmit,
    formState: { isSubmitting },
  } = form;

  async function submit(values: MoneyMovementValues) {
    setError(null);
    try {
      await saveInvoicePayment(
        {
          invoiceId: invoice.id,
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
      const message = toRustMessage(e);
      if (message.key === "invoices.errors.overpaid") form.setError("amount", { message: message.key }, { shouldFocus: true });
      else setError(message);
    }
  }

  return (
    <FormProvider {...form}>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
        <DialogHeader>
          <DialogTitle>{payment ? t("invoices.payment.editTitle") : t("invoices.payment.addTitle")}</DialogTitle>
          <DialogDescription>
            {t("invoices.payment.description", {
              number: invoice.number.toLocaleString(language.code),
              supplier: invoice.supplierName,
            })}
          </DialogDescription>
        </DialogHeader>

        <PaymentFields
          id="invoice-payment"
          amountLabel={t("invoices.payment.amount")}
          paidOnLabel={t("invoices.payment.paidOn")}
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
