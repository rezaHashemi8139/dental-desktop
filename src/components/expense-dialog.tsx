import { useState } from "react";
import { Controller, FormProvider, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { expenseSchema, type ExpenseFormValues, type ExpenseValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { saveExpense, type Expense, type ExpenseCategory } from "@/lib/expenses";
import { NO_CHOICE } from "@/components/expense-parts";
import { FormField } from "@/components/form-field";
import { moneyMovementDefaults, paidAtOf, PaymentFields } from "@/components/payment-fields";
import { SelectField } from "@/components/select-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** Longest title and payee (MAX_NAME_CHARS in src-tauri/src/expenses.rs). */
const NAME_MAX = 200;

interface ExpenseFormProps {
  expense?: Expense;
  categories: ExpenseCategory[];
  onSaved: () => void;
}

/**
 * Records a running cost, or edits one (`expense`): its title, category and
 * payee, and how it was paid. Saved on this computer only.
 */
export function ExpenseDialog({
  open,
  onOpenChange,
  ...props
}: ExpenseFormProps & { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens, so a new one starts at the current time. */}
        {open && <ExpenseForm {...props} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function ExpenseForm({ expense, categories, onSaved, onCancel }: ExpenseFormProps & { onCancel: () => void }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [now] = useState(() => Date.now());
  const form = useForm<ExpenseFormValues, unknown, ExpenseValues>({
    resolver: zodResolver(expenseSchema),
    defaultValues: {
      ...moneyMovementDefaults(expense?.paidAt ?? now),
      amount: expense?.amount ?? null,
      method: expense?.method ?? "cash",
      reference: expense?.reference ?? "",
      notes: expense?.notes ?? "",
      categoryId: expense?.categoryId ?? NO_CHOICE,
      title: expense?.title ?? "",
      payee: expense?.payee ?? "",
    },
  });
  const {
    control,
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = form;

  async function submit(values: ExpenseValues) {
    setError(null);
    try {
      await saveExpense(
        {
          categoryId: values.categoryId === NO_CHOICE ? null : values.categoryId,
          title: values.title,
          amount: values.amount!,
          method: values.method,
          paidAt: paidAtOf(values, expense?.paidAt),
          reference: values.reference,
          payee: values.payee,
          notes: values.notes,
        },
        expense?.id,
      );
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  const categoryOptions = [
    { value: NO_CHOICE, label: t("expenses.noCategory") },
    ...categories.map((category) => ({ value: category.id, label: category.name })),
  ];

  return (
    <FormProvider {...form}>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
        <DialogHeader>
          <DialogTitle>{expense ? t("expenses.dialog.editTitle") : t("expenses.dialog.addTitle")}</DialogTitle>
          <DialogDescription>{t("payments.localOnly")}</DialogDescription>
        </DialogHeader>

        <FormField
          id="expense-title"
          label={t("expenses.fields.title")}
          error={fieldError(errors.title)}
          maxLength={NAME_MAX}
          autoFocus
          {...register("title")}
        />
        <div className="grid gap-4 sm:grid-cols-2">
          <Controller
            control={control}
            name="categoryId"
            render={({ field, fieldState }) => (
              <SelectField
                id="expense-category"
                label={t("expenses.fields.category")}
                placeholder={t("expenses.noCategory")}
                error={fieldError(fieldState.error)}
                options={categoryOptions}
                value={field.value}
                onValueChange={field.onChange}
                triggerRef={field.ref}
              />
            )}
          />
          <FormField
            id="expense-payee"
            label={t("expenses.fields.payee")}
            hint={t("expenses.hints.payee")}
            error={fieldError(errors.payee)}
            maxLength={NAME_MAX}
            {...register("payee")}
          />
        </div>

        <PaymentFields id="expense" amountLabel={t("expenses.fields.amount")} paidOnLabel={t("expenses.fields.paidOn")} />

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
