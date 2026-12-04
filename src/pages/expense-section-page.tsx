import { useCallback, useState } from "react";
import { PlusIcon, TagsIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { deleteExpense, listExpenseCategories, type CategorySection, type Expense } from "@/lib/expenses";
import { listLocalUsers } from "@/lib/patients";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { ExpenseCategoriesDialog } from "@/components/expense-categories-dialog";
import { ExpenseDialog } from "@/components/expense-dialog";
import { ExpenseList } from "@/components/expense-list";
import {
  canChangeExpense,
  EXPENSE_PAGE_CLASS,
  ExpensePageHeader,
  ExpensePageStatus,
} from "@/components/expense-parts";
import { usePatientData, userNameIn } from "@/components/patient-parts";
import { Button } from "@/components/ui/button";

/** What is open over the page. */
type Open = { kind: "expense"; expense?: Expense } | { kind: "categories" };

/**
 * /expenses/purchases and /expenses/services: general purchases, or services and
 * repairs, each in the clinic's own categories. Stored on this computer only.
 */
export function ExpenseSectionPage({ section }: { section: CategorySection }) {
  const { t } = useTranslation();
  const session = useSession();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const [open, setOpen] = useState<Open | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  const [version, setVersion] = useState(0);
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [users, categories] = await Promise.all([listLocalUsers(), listExpenseCategories()]);
      return { users, categories: categories.filter((category) => category.section === section) };
    }, [section]),
  );

  if (!session) return null;
  // The header and list show at once; the names and categories follow.
  const users = data?.users ?? [];
  const categories = data?.categories ?? [];

  const close = () => setOpen(null);
  const changed = () => {
    close();
    setConfirm(null);
    setVersion((n) => n + 1);
  };
  const askDelete = (expense: Expense) =>
    setConfirm({
      title: t("expenses.deleteDialog.title"),
      description: t("expenses.deleteDialog.description", {
        title: expense.title,
        amount: formatMoney(expense.amount),
        date: formatDate(expense.paidAt, { dateStyle: "medium" }),
      }),
      confirm: t("payments.deleteDialog.confirm"),
      action: () => deleteExpense(expense.id),
    });

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <ExpensePageHeader
        title={t(`expenses.sections.${section}.title`)}
        description={t(`expenses.sections.${section}.description`)}
        actions={
          can(session, "expenses.record") && (
            <>
              <Button variant="outline" onClick={() => setOpen({ kind: "categories" })}>
                <TagsIcon data-icon="inline-start" />
                {t("expenses.categories.manage")}
              </Button>
              <Button onClick={() => setOpen({ kind: "expense" })}>
                <PlusIcon data-icon="inline-start" />
                {t(`expenses.add.${section}`)}
              </Button>
            </>
          )
        }
      />
      {error && <ExpensePageStatus error={error} />}

      <ExpenseList
        section={section}
        version={version}
        userName={userNameIn(users)}
        canChange={(expense) => canChangeExpense(session, expense.recordedBy)}
        onEdit={(expense) => setOpen({ kind: "expense", expense })}
        onDelete={askDelete}
      />

      <ExpenseDialog
        open={open?.kind === "expense"}
        onOpenChange={(next) => !next && close()}
        section={section}
        expense={open?.kind === "expense" ? open.expense : undefined}
        categories={categories}
        recurring={[]}
        onSaved={changed}
      />
      <ExpenseCategoriesDialog
        section={section}
        categories={categories}
        open={open?.kind === "categories"}
        onOpenChange={(next) => !next && close()}
        onChanged={() => {
          void reload();
          setVersion((n) => n + 1);
        }}
      />
      <ConfirmDialog request={confirm} onClose={() => setConfirm(null)} onDone={changed} />
    </div>
  );
}
