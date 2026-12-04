import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { recurringExpenseSchema, type RecurringExpenseFormValues, type RecurringExpenseValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { fieldError } from "@/lib/form";
import { INTERVAL_UNITS, saveRecurringExpense, type Recurring } from "@/lib/expenses";
import { FormField } from "@/components/form-field";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";

/** Longest name and notes (src-tauri/src/expenses.rs). */
const NAME_MAX = 200;
const NOTES_MAX = 1000;

/**
 * Adds an expense paid again and again, such as rent or a salary, or edits one
 * (`recurring`): its name, usual amount and how often it is due.
 */
export function RecurringExpenseDialog({
  open,
  onOpenChange,
  recurring,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  recurring?: Recurring;
  onSaved: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {open && <RecurringForm recurring={recurring} onSaved={onSaved} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function RecurringForm({ recurring, onSaved, onCancel }: { recurring?: Recurring; onSaved: () => void; onCancel: () => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    control,
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<RecurringExpenseFormValues, unknown, RecurringExpenseValues>({
    resolver: zodResolver(recurringExpenseSchema(language.code)),
    defaultValues: {
      name: recurring?.name ?? "",
      amount: recurring?.amount || null,
      intervalUnit: recurring?.intervalUnit ?? "month",
      intervalCount: (recurring?.intervalCount ?? 1).toLocaleString(language.code),
      notes: recurring?.notes ?? "",
    },
  });

  async function submit(values: RecurringExpenseValues) {
    setError(null);
    try {
      await saveRecurringExpense({ ...values, amount: values.amount ?? 0 }, recurring?.id);
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  const units = INTERVAL_UNITS.map((unit) => ({ value: unit, label: t(`expenses.intervals.${unit}`) }));

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{recurring ? t("expenses.recurring.editTitle") : t("expenses.recurring.addTitle")}</DialogTitle>
        <DialogDescription>{t("expenses.recurring.dialogDescription")}</DialogDescription>
      </DialogHeader>

      <FormField
        id="recurring-name"
        label={t("expenses.recurring.fields.name")}
        hint={t("expenses.recurring.hints.name")}
        error={fieldError(errors.name)}
        maxLength={NAME_MAX}
        autoFocus
        {...register("name")}
      />

      <div className="flex flex-col gap-1.5">
        <Label htmlFor="recurring-amount" className="mb-1">
          {t("expenses.recurring.fields.amount")}
        </Label>
        <Controller
          control={control}
          name="amount"
          render={({ field }) => (
            <MoneyInput
              id="recurring-amount"
              ref={field.ref}
              aria-describedby="recurring-amount-hint"
              value={field.value}
              onChange={field.onChange}
            />
          )}
        />
        <p id="recurring-amount-hint" className="text-xs text-muted-foreground">
          {t("expenses.recurring.hints.amount")}
        </p>
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <FormField
          id="recurring-count"
          label={t("expenses.recurring.fields.every")}
          error={fieldError(errors.intervalCount)}
          inputMode="numeric"
          maxLength={3}
          {...register("intervalCount")}
        />
        <Controller
          control={control}
          name="intervalUnit"
          render={({ field }) => (
            <SelectField
              id="recurring-unit"
              label={t("expenses.recurring.fields.unit")}
              placeholder={t("expenses.recurring.fields.unit")}
              error={fieldError(errors.intervalUnit)}
              options={units}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
      </div>

      <TextareaField
        id="recurring-notes"
        label={t("payments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={NOTES_MAX}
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
