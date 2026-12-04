import { useCallback, useState } from "react";
import { ArchiveIcon, ArchiveRestoreIcon, BanknoteIcon, PencilIcon, PlusIcon, RepeatIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  deleteExpense,
  listRecurringExpenses,
  setRecurringExpenseArchived,
  type Expense,
  type IntervalUnit,
  type Recurring,
} from "@/lib/expenses";
import { listLocalUsers } from "@/lib/patients";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { ExpenseDialog } from "@/components/expense-dialog";
import { ExpenseList } from "@/components/expense-list";
import {
  canChangeExpense,
  EXPENSE_PAGE_CLASS,
  ExpensePageHeader,
  ExpensePageStatus,
} from "@/components/expense-parts";
import { usePatientData, userNameIn } from "@/components/patient-parts";
import { RecurringExpenseDialog } from "@/components/recurring-expense-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** What is open over the page. */
type Open =
  | { kind: "recurring"; recurring?: Recurring }
  | { kind: "payment"; recurringId?: string; expense?: Expense };

/** When a payment `count` `unit`s after `from` (unix milliseconds) is due. */
function dueAfter(from: number, unit: IntervalUnit, count: number): number {
  const date = new Date(from);
  if (unit === "day") date.setDate(date.getDate() + count);
  else if (unit === "week") date.setDate(date.getDate() + 7 * count);
  else if (unit === "month") date.setMonth(date.getMonth() + count);
  else date.setFullYear(date.getFullYear() + count);
  return date.getTime();
}

/**
 * /expenses/recurring: expenses paid again and again, such as rent, salaries or
 * bills, when each is next due, and every payment made. Stored on this computer only.
 */
export function RecurringExpensesPage() {
  const { t } = useTranslation();
  const session = useSession();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const [open, setOpen] = useState<Open | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  const [version, setVersion] = useState(0);
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [users, recurring] = await Promise.all([listLocalUsers(), listRecurringExpenses()]);
      return { users, recurring };
    }, []),
  );

  if (!session) return null;

  const record = can(session, "expenses.record");
  const close = () => setOpen(null);
  const changed = () => {
    close();
    setConfirm(null);
    setVersion((n) => n + 1);
    void reload();
  };

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <ExpensePageHeader
        title={t("expenses.sections.recurring.title")}
        description={t("expenses.sections.recurring.description")}
        actions={
          record && (
            <>
              <Button variant="outline" onClick={() => setOpen({ kind: "recurring" })}>
                <PlusIcon data-icon="inline-start" />
                {t("expenses.recurring.add")}
              </Button>
              <Button onClick={() => setOpen({ kind: "payment" })}>
                <BanknoteIcon data-icon="inline-start" />
                {t("expenses.add.recurring")}
              </Button>
            </>
          )
        }
      />

      {/* The header and payments show at once; the recurring expenses follow. */}
      {error || !data ? (
        <ExpensePageStatus error={error} />
      ) : (
        <RecurringCard
          recurring={data.recurring}
          canRecord={record}
          onPay={(item) => setOpen({ kind: "payment", recurringId: item.id })}
          onEdit={(item) => setOpen({ kind: "recurring", recurring: item })}
          onChanged={changed}
        />
      )}

      <ExpenseList
        section="recurring"
        version={version}
        userName={userNameIn(data?.users ?? [])}
        canChange={(expense) => canChangeExpense(session, expense.recordedBy)}
        onEdit={(expense) => setOpen({ kind: "payment", expense })}
        onDelete={(expense) =>
          setConfirm({
            title: t("expenses.deleteDialog.title"),
            description: t("expenses.deleteDialog.description", {
              title: expense.title,
              amount: formatMoney(expense.amount),
              date: formatDate(expense.paidAt, { dateStyle: "medium" }),
            }),
            confirm: t("payments.deleteDialog.confirm"),
            action: () => deleteExpense(expense.id),
          })
        }
      />

      <RecurringExpenseDialog
        open={open?.kind === "recurring"}
        onOpenChange={(next) => !next && close()}
        recurring={open?.kind === "recurring" ? open.recurring : undefined}
        onSaved={changed}
      />
      <ExpenseDialog
        open={open?.kind === "payment"}
        onOpenChange={(next) => !next && close()}
        section="recurring"
        expense={open?.kind === "payment" ? open.expense : undefined}
        recurringId={open?.kind === "payment" ? open.recurringId : undefined}
        categories={[]}
        recurring={data?.recurring ?? []}
        onSaved={changed}
      />
      <ConfirmDialog request={confirm} onClose={() => setConfirm(null)} onDone={changed} />
    </div>
  );
}

/** The recurring expenses, those still paid first; the archived ones on request. */
function RecurringCard({
  recurring,
  canRecord,
  onPay,
  onEdit,
  onChanged,
}: {
  recurring: Recurring[];
  canRecord: boolean;
  onPay: (recurring: Recurring) => void;
  onEdit: (recurring: Recurring) => void;
  onChanged: () => void;
}) {
  const { t } = useTranslation();
  const [showArchived, setShowArchived] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const shown = recurring.filter((item) => showArchived || !item.archived);

  async function setArchived(item: Recurring, archived: boolean) {
    setError(null);
    try {
      await setRecurringExpenseArchived(item.id, archived);
      onChanged();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-center gap-3">
          <CardTitle className="flex flex-1 items-center gap-2">
            <RepeatIcon className="size-4 text-muted-foreground" />
            {t("expenses.recurring.title")}
          </CardTitle>
          <div className="flex items-center gap-2">
            <Switch id="recurring-archived" checked={showArchived} onCheckedChange={setShowArchived} />
            <Label htmlFor="recurring-archived" className="text-xs font-normal">
              {t("expenses.recurring.showArchived")}
            </Label>
          </div>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {shown.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("expenses.recurring.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {shown.map((item) => (
              <RecurringRow
                key={item.id}
                recurring={item}
                canRecord={canRecord}
                onPay={() => onPay(item)}
                onEdit={() => onEdit(item)}
                onArchive={() => setArchived(item, !item.archived)}
              />
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

function RecurringRow({
  recurring,
  canRecord,
  onPay,
  onEdit,
  onArchive,
}: {
  recurring: Recurring;
  canRecord: boolean;
  onPay: () => void;
  onEdit: () => void;
  onArchive: () => void;
}) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const { intervalUnit, intervalCount, lastPaidAt } = recurring;
  const due = lastPaidAt === null ? null : dueAfter(lastPaidAt, intervalUnit, intervalCount);
  const overdue = !recurring.archived && due !== null && due < Date.now();

  return (
    <li className="flex flex-wrap items-start gap-3 p-3 text-sm">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{recurring.name}</span>
          <Badge variant="secondary">
            {intervalCount === 1
              ? t(`expenses.every.${intervalUnit}`)
              : t(`expenses.everyN.${intervalUnit}`, { number: intervalCount.toLocaleString(language.code) })}
          </Badge>
          {recurring.archived && <Badge variant="outline">{t("expenses.recurring.archived")}</Badge>}
          {overdue && <Badge variant="destructive">{t("expenses.recurring.overdue")}</Badge>}
        </div>
        <div className="text-xs text-muted-foreground">
          {lastPaidAt === null
            ? t("expenses.recurring.neverPaid")
            : t("expenses.recurring.lastPaid", {
                date: formatDate(lastPaidAt, { dateStyle: "medium" }),
                due: formatDate(due!, { dateStyle: "medium" }),
              })}
        </div>
        {recurring.paymentCount > 0 && (
          <div className="text-xs text-muted-foreground">
            {t("expenses.recurring.paidTotal", {
              number: recurring.paymentCount.toLocaleString(language.code),
              amount: formatMoney(recurring.paidTotal),
            })}
          </div>
        )}
        {recurring.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{recurring.notes}</p>}
      </div>
      {recurring.amount > 0 && <span className="font-semibold tabular-nums">{formatMoney(recurring.amount)}</span>}
      {canRecord && (
        <div className="flex items-center gap-1">
          {!recurring.archived && (
            <Button variant="outline" size="sm" onClick={onPay}>
              <BanknoteIcon data-icon="inline-start" />
              {t("expenses.recurring.pay")}
            </Button>
          )}
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t("payments.edit")}
            title={t("payments.edit")}
            onClick={onEdit}
          >
            <PencilIcon />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={recurring.archived ? t("expenses.recurring.restore") : t("expenses.recurring.archive")}
            title={recurring.archived ? t("expenses.recurring.restore") : t("expenses.recurring.archive")}
            onClick={onArchive}
          >
            {recurring.archived ? <ArchiveRestoreIcon /> : <ArchiveIcon />}
          </Button>
        </div>
      )}
    </li>
  );
}
