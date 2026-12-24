import { useState } from "react";
import { Controller, FormProvider, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { aiTopUpSchema, ALL_CLINICS, type AiTopUpValues } from "@/auth/schemas";
import { useRialCurrency } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { createAiTopUp, transferInput, type AiClinicBalance, type PaymentAccount } from "@/lib/billing";
import { fieldError } from "@/lib/form";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { transferDefaults, TransferFields } from "@/components/transfer-fields";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";

interface AiTopUpDialogProps extends AiTopUpFormProps {
  open: boolean;
}

/**
 * Topping up the assistant's balance, for one clinic or for all: the owner transfers the money
 * themselves, then reports the transfer here; the balance grows once an administrator approves it.
 */
export function AiTopUpDialog({ open, ...form }: AiTopUpDialogProps) {
  return (
    <Dialog open={open} onOpenChange={(next) => !next && form.onClose()}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        <AiTopUpForm {...form} />
      </DialogContent>
    </Dialog>
  );
}

interface AiTopUpFormProps {
  clinics: AiClinicBalance[];
  accounts: PaymentAccount[];
  onClose: () => void;
  onCreated: () => void;
}

function AiTopUpForm({ clinics, accounts, onClose, onCreated }: AiTopUpFormProps) {
  const { t } = useTranslation();
  const rialCurrency = useRialCurrency();
  const [error, setError] = useState<RustMessage | null>(null);
  const form = useForm<AiTopUpValues>({
    resolver: zodResolver(aiTopUpSchema),
    defaultValues: { ...transferDefaults(accounts), scope: ALL_CLINICS, amountRials: null },
  });
  const { control, handleSubmit, formState } = form;
  const { errors, isSubmitting } = formState;

  const scopes = [
    { value: ALL_CLINICS, label: t("billing.topUp.allClinics") },
    ...clinics.map((clinic) => ({ value: clinic.clinicId, label: clinic.clinicName })),
  ];

  async function submit(values: AiTopUpValues) {
    setError(null);
    try {
      await createAiTopUp({
        clinicId: values.scope === ALL_CLINICS ? null : values.scope,
        // The schema refuses an empty amount.
        amountRials: values.amountRials!,
        ...transferInput(values),
      });
      onCreated();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <FormProvider {...form}>
      <DialogHeader>
        <DialogTitle>{t("billing.topUp.title")}</DialogTitle>
        <DialogDescription>{t("billing.topUp.description")}</DialogDescription>
      </DialogHeader>
      <form className="flex flex-col gap-5" onSubmit={handleSubmit(submit)} noValidate>
        {clinics.length > 1 && (
          <Controller
            control={control}
            name="scope"
            render={({ field }) => (
              <SelectField
                id="top-up-scope"
                label={t("billing.topUp.scope")}
                placeholder=""
                error={null}
                options={scopes}
                value={field.value}
                onValueChange={field.onChange}
                triggerRef={field.ref}
              />
            )}
          />
        )}
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="top-up-amount" className="mb-1">
            {t("billing.topUp.amount")}
          </Label>
          <Controller
            control={control}
            name="amountRials"
            render={({ field, fieldState }) => (
              <MoneyInput
                id="top-up-amount"
                ref={field.ref}
                currency={rialCurrency}
                aria-invalid={!!fieldState.error}
                aria-describedby={fieldState.error ? "top-up-amount-error" : undefined}
                value={field.value}
                onChange={field.onChange}
              />
            )}
          />
          {errors.amountRials && (
            <p id="top-up-amount-error" className="text-xs text-destructive">
              {fieldError(errors.amountRials)}
            </p>
          )}
        </div>

        <TransferFields accounts={accounts} />

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}

        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose} disabled={isSubmitting}>
            {t("billing.purchase.cancel")}
          </Button>
          <Button type="submit" disabled={isSubmitting || accounts.length === 0}>
            {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
            {t(isSubmitting ? "billing.purchase.working" : "billing.purchase.submit")}
          </Button>
        </DialogFooter>
      </form>
    </FormProvider>
  );
}
