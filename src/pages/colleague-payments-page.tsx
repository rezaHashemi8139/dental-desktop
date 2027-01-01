import { useEffect, useState } from "react";
import { PencilIcon, PlusIcon, Trash2Icon, UsersRoundIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useCalendar, useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  deleteColleaguePayment,
  listColleaguePayments,
  type ColleaguePayment,
  type ColleaguePaymentList,
} from "@/lib/colleague-payments";
import { listLocalUsers, type LocalUser } from "@/lib/patients";
import { calendarMonth } from "@/lib/work-hours";
import { ColleaguePaymentDialog } from "@/components/colleague-payment-dialog";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { EXPENSE_PAGE_CLASS, ExpensePageHeader, ExpensePageStatus, MoneyTotals } from "@/components/expense-parts";
import { userNameIn } from "@/components/patient-parts";
import { ALL_USERS, MonthNav, UserSelect } from "@/components/work-hours-parts";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

/** What is open over the page: the payment form, for a new payment or `payment`. */
type Open = { payment?: ColleaguePayment };

/**
 * /expenses/colleagues: what the clinic paid its colleagues in a month (salaries,
 * advances, bonuses, doctors' shares), with each one's total. A role sees everyone's
 * payments, or only the user's own. Stored on this computer only.
 */
export function ColleaguePaymentsPage() {
  const { t } = useTranslation();
  const session = useSession();
  const { calendar } = useCalendar();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  // Any moment in the month shown: the month itself follows the calendar.
  const [anchor, setAnchor] = useState(() => Date.now());
  const [userId, setUserId] = useState(ALL_USERS);
  const [users, setUsers] = useState<LocalUser[]>([]);
  const [list, setList] = useState<ColleaguePaymentList | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  const [version, setVersion] = useState(0);
  const month = calendarMonth(anchor, calendar);

  useEffect(() => {
    listLocalUsers().then(setUsers, (e) => setError(toRustMessage(e)));
  }, []);

  useEffect(() => {
    let current = true;
    listColleaguePayments(month.start, month.end, userId === ALL_USERS ? undefined : userId).then(
      (result) => {
        if (!current) return;
        setList(result);
        setError(null);
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [month.start, month.end, userId, version]);

  if (!session) return null;
  const viewAll = can(session, "colleaguePayments.viewAll");
  const record = can(session, "colleaguePayments.record");
  const userName = (id: string) => userNameIn(users)(id) ?? t("treatments.unknown");

  const close = () => setOpen(null);
  const changed = () => {
    close();
    setConfirm(null);
    setVersion((n) => n + 1);
  };
  const askDelete = (payment: ColleaguePayment) =>
    setConfirm({
      title: t("colleaguePayments.deleteDialog.title"),
      description: t("colleaguePayments.deleteDialog.description", {
        name: userName(payment.userId),
        amount: formatMoney(payment.amount),
        date: formatDate(payment.paidAt, { dateStyle: "medium" }),
      }),
      confirm: t("payments.deleteDialog.confirm"),
      action: () => deleteColleaguePayment(payment.id),
    });

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <ExpensePageHeader
        title={t("colleaguePayments.title")}
        description={viewAll ? t("colleaguePayments.description") : t("colleaguePayments.ownDescription")}
        actions={
          <>
            <MonthNav month={month} onChange={setAnchor} />
            {record && (
              <Button onClick={() => setOpen({})} data-guide={t("guide.colleaguePayments.add")}>
                <PlusIcon data-icon="inline-start" />
                {t("colleaguePayments.add")}
              </Button>
            )}
          </>
        }
      />
      {viewAll && (
        <UserSelect
          users={users}
          value={userId}
          onChange={setUserId}
          allLabel={t("colleaguePayments.allColleagues")}
          guide={t("guide.colleaguePayments.colleague")}
        />
      )}

      {error || !list ? (
        <ExpensePageStatus error={error} />
      ) : (
        <>
          <MoneyTotals
            guide={t("guide.colleaguePayments.total")}
            totals={[{ label: t("colleaguePayments.paid"), value: list.total }]}
          />
          {viewAll && userId === ALL_USERS && list.totals.length > 0 && <TotalsCard list={list} userName={userName} />}
          <PaymentsCard
            list={list}
            userName={userName}
            canChange={record}
            onEdit={(payment) => setOpen({ payment })}
            onDelete={askDelete}
          />
        </>
      )}

      <ColleaguePaymentDialog
        open={open !== null}
        onOpenChange={(next) => !next && close()}
        payment={open?.payment}
        users={users}
        userId={userId === ALL_USERS ? undefined : userId}
        onSaved={changed}
      />
      <ConfirmDialog request={confirm} onClose={() => setConfirm(null)} onDone={changed} />
    </div>
  );
}

/** What each colleague was paid in the month, the most paid first. */
function TotalsCard({ list, userName }: { list: ColleaguePaymentList; userName: (id: string) => string }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  return (
    <Card data-guide={t("guide.colleaguePayments.byColleague")} data-guide-title={t("colleaguePayments.byColleague")}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <UsersRoundIcon className="size-4 text-muted-foreground" />
          {t("colleaguePayments.byColleague")}
        </CardTitle>
      </CardHeader>
      <CardContent>
        <ul className="flex flex-col divide-y rounded-lg border">
          {list.totals.map((total) => (
            <li key={total.userId} className="flex items-center gap-3 p-3 text-sm">
              <span className="min-w-0 flex-1 truncate">{userName(total.userId)}</span>
              <span className="text-xs text-muted-foreground">
                {t("colleaguePayments.count", { number: total.count.toLocaleString(language.code) })}
              </span>
              <span className="font-semibold tabular-nums">{formatMoney(total.total)}</span>
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}

function PaymentsCard({
  list,
  userName,
  canChange,
  onEdit,
  onDelete,
}: {
  list: ColleaguePaymentList;
  userName: (id: string) => string;
  canChange: boolean;
  onEdit: (payment: ColleaguePayment) => void;
  onDelete: (payment: ColleaguePayment) => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  return (
    <Card data-guide={t("guide.colleaguePayments.list")} data-guide-title={t("colleaguePayments.list")}>
      <CardHeader>
        <CardTitle>{t("colleaguePayments.list")}</CardTitle>
      </CardHeader>
      <CardContent>
        {list.payments.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("expenses.dashboard.nothingPaid")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {list.payments.map((payment) => (
              <li key={payment.id} className="flex items-start gap-3 p-3 text-sm">
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{userName(payment.userId)}</span>
                    <Badge variant="outline">{t(`colleaguePayments.kinds.${payment.kind}`)}</Badge>
                    <Badge variant="secondary">{t(`payments.methods.${payment.method}`)}</Badge>
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" })} ·{" "}
                    {t("payments.recordedBy", { name: userName(payment.recordedBy) })}
                  </div>
                  {payment.reference && (
                    <div className="text-xs text-muted-foreground">
                      {t("payments.fields.reference")}:{" "}
                      <span dir="ltr" className="font-mono">
                        {payment.reference}
                      </span>
                    </div>
                  )}
                  {payment.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{payment.notes}</p>}
                </div>
                <span className="font-semibold tabular-nums">{formatMoney(payment.amount)}</span>
                {canChange && (
                  <>
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      aria-label={t("payments.edit")}
                      title={t("payments.edit")}
                      onClick={() => onEdit(payment)}
                    >
                      <PencilIcon />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      className="text-destructive"
                      aria-label={t("payments.delete")}
                      title={t("payments.delete")}
                      onClick={() => onDelete(payment)}
                    >
                      <Trash2Icon />
                    </Button>
                  </>
                )}
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
