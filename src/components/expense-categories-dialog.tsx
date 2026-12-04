import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, PencilIcon, PlusIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { expenseCategorySchema, type ExpenseCategoryValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import {
  deleteExpenseCategory,
  saveExpenseCategory,
  type CategorySection,
  type ExpenseCategory,
} from "@/lib/expenses";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";

/** Longest name (MAX_NAME_CHARS in src-tauri/src/expenses.rs). */
const NAME_MAX = 200;

/**
 * The clinic's own categories of purchases or of services: adds, renames and
 * deletes them. A category still used by an expense cannot be deleted.
 */
export function ExpenseCategoriesDialog({
  section,
  categories,
  open,
  onOpenChange,
  onChanged,
}: {
  section: CategorySection;
  /** The section's categories, by name. */
  categories: ExpenseCategory[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** After any change, to load the categories again. */
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const [renaming, setRenaming] = useState<ExpenseCategory | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    register,
    handleSubmit,
    reset,
    formState: { errors, isSubmitting },
  } = useForm<ExpenseCategoryValues>({ resolver: zodResolver(expenseCategorySchema), defaultValues: { name: "" } });

  function startRenaming(category: ExpenseCategory | null) {
    setRenaming(category);
    setError(null);
    reset({ name: category?.name ?? "" });
  }

  async function submit(values: ExpenseCategoryValues) {
    setError(null);
    try {
      await saveExpenseCategory(section, values.name, renaming?.id);
      startRenaming(null);
      onChanged();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  async function remove(category: ExpenseCategory) {
    setDeleting(category.id);
    setError(null);
    try {
      await deleteExpenseCategory(category.id);
      if (renaming?.id === category.id) startRenaming(null);
      onChanged();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setDeleting(null);
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) startRenaming(null);
        onOpenChange(next);
      }}
    >
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t(`expenses.categories.title.${section}`)}</DialogTitle>
          <DialogDescription>{t("expenses.categories.description")}</DialogDescription>
        </DialogHeader>

        <form className="flex flex-col gap-1.5" onSubmit={handleSubmit(submit)} noValidate>
          <div className="flex gap-2">
            <Input
              aria-label={renaming ? t("expenses.categories.rename") : t("expenses.categories.add")}
              placeholder={t("expenses.categories.placeholder")}
              aria-invalid={!!errors.name}
              maxLength={NAME_MAX}
              {...register("name")}
            />
            <Button type="submit" disabled={isSubmitting}>
              {isSubmitting ? (
                <LoaderCircleIcon className="animate-spin" />
              ) : renaming ? (
                <PencilIcon data-icon="inline-start" />
              ) : (
                <PlusIcon data-icon="inline-start" />
              )}
              {renaming ? t("expenses.categories.rename") : t("expenses.categories.add")}
            </Button>
            {renaming && (
              <Button type="button" variant="outline" onClick={() => startRenaming(null)}>
                {t("patients.dialog.cancel")}
              </Button>
            )}
          </div>
          {errors.name && <p className="text-xs text-destructive">{fieldError(errors.name)}</p>}
        </form>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}

        {categories.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("expenses.categories.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {categories.map((category) => (
              <li key={category.id} className="flex items-center gap-2 px-3 py-1.5 text-sm">
                <span className="min-w-0 flex-1 truncate">{category.name}</span>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t("expenses.categories.rename")}
                  title={t("expenses.categories.rename")}
                  onClick={() => startRenaming(category)}
                >
                  <PencilIcon />
                </Button>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="text-destructive"
                  aria-label={t("payments.delete")}
                  title={t("payments.delete")}
                  disabled={deleting !== null}
                  onClick={() => remove(category)}
                >
                  {deleting === category.id ? <LoaderCircleIcon className="animate-spin" /> : <Trash2Icon />}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}
