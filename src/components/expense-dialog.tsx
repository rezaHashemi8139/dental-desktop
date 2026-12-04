import { useState } from "react";
import { Controller, FormProvider, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { expenseSchema, type ExpenseFormValues, type ExpenseValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { saveExpense, type Expense, type ExpenseCategory, type ExpenseSection, type Recurring } from "@/lib/expenses";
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
  section: ExpenseSection;
  expense?: Expense;
  /** The section's categories; unused for recurring payments. */
  categories: ExpenseCategory[];
  /** The recurring expenses a payment can be for; unused in other sections. */
  recurring: Recurring[];
  /** The recurring expense a new payment starts with. */
  recurringId?: string;
  onSaved: () => void;
}

/**
 * Records an expense of `section`, or edits one (`expense`): a payment of a
 * recurring expense, or a purchase or service with its own title, category and
 * payee. Saved on this computer only.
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

function ExpenseForm({
  section,
  expense,
  categories,
  recurring,
  recurringId,
  onSaved,
  onCancel,
}: ExpenseFormProps & { onCancel: () => void }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [now] = useState(() => Date.now());
  const initialRecurring = recurring.find((item) => item.id === (expense?.recurringId ?? recurringId));
  const form = useForm<ExpenseFormValues, unknown, ExpenseValues>({
    resolver: zodResolver(expenseSchema(section)),
    defaultValues: {
      ...moneyMovementDefaults(expense?.paidAt ?? now),
      amount: expense?.amount ?? (initialRecurring?.amount || null),
      method: expense?.method ?? "cash",
      reference: expense?.reference ?? "",
      notes: expense?.notes ?? "",
      categoryId: expense?.categoryId ?? NO_CHOICE,
      recurringId: initialRecurring?.id ?? "",
      title: section === "recurring" ? "" : (expense?.title ?? ""),
      payee: expense?.payee ?? "",
    },
  });
  const {
    control,
    register,
    getValues,
    setValue,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = form;

  async function submit(values: ExpenseValues) {
    setError(null);
    try {
      await saveExpense(
        {
          section,
          categoryId: values.categoryId === NO_CHOICE ? null : values.categoryId,
          recurringId: values.recurringId || null,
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

  // An archived recurring expense is offered only to the payment already made for it.
  const recurringOptions = recurring
    .filter((item) => !item.archived || item.id === expense?.recurringId)
    .map((item) => ({ value: item.id, label: item.name }));
  const categoryOptions = [
    { value: NO_CHOICE, label: t("expenses.noCategory") },
    ...categories.map((category) => ({ value: category.id, label: category.name })),
  ];

  return (
    <FormProvider {...form}>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
        <DialogHeader>
          <DialogTitle>{expense ? t("expenses.dialog.editTitle") : t(`expenses.dialog.addTitle.${section}`)}</DialogTitle>
          <DialogDescription>{t("payments.localOnly")}</DialogDescription>
        </DialogHeader>

        {section === "recurring" ? (
          <Controller
            control={control}
            name="recurringId"
            render={({ field, fieldState }) => (
              <SelectField
                id="expense-recurring"
                label={t("expenses.fields.recurring")}
                placeholder={t("expenses.placeholders.recurring")}
                error={fieldError(fieldState.error)}
                options={recurringOptions}
                value={field.value}
                onValueChange={(value) => {
                  field.onChange(value);
                  // Its usual amount, unless one was typed already.
                  const amount = recurring.find((item) => item.id === value)?.amount;
                  if (amount && getValues("amount") === null) setValue("amount", amount);
                }}
                triggerRef={field.ref}
              />
            )}
          />
        ) : (
          <>
            <FormField
              id="expense-title"
              label={t(`expenses.fields.title.${section}`)}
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
                hint={t(`expenses.hints.payee.${section}`)}
                error={fieldError(errors.payee)}
                maxLength={NAME_MAX}
                {...register("payee")}
              />
            </div>
          </>
        )}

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
