import { useEffect, useState } from "react";
import { Link, type LinkProps } from "@tanstack/react-router";
import { ChevronLeftIcon, ReceiptIcon, TruckIcon, WalletIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCalendar, useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { expenseSummary, type ExpenseSummary, type SectionTotal } from "@/lib/expenses";
import { cn } from "@/lib/utils";
import { calendarMonth } from "@/lib/work-hours";
import {
  EXPENSE_PAGE_CLASS,
  ExpensePageHeader,
  ExpensePageStatus,
  MoneyTotals,
  OWED_CLASS,
} from "@/components/expense-parts";
import { MonthNav } from "@/components/work-hours-parts";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

/** The page of each section's expenses or invoices. */
const SECTION_PAGES: Record<SectionTotal["section"], LinkProps["to"]> = {
  running: "/expenses/running",
  invoices: "/expenses/invoices",
  colleagues: "/expenses/colleagues",
};

/**
 * /expenses: what the clinic paid in a month, in total and by section, its latest
 * payments, and what it owes its suppliers now. Payments to colleagues count only
 * for roles that see them all. Read from this computer only.
 */
export function ExpensesPage() {
  const { t } = useTranslation();
  const { calendar } = useCalendar();
  // Any moment in the month shown: the month itself follows the calendar.
  const [anchor, setAnchor] = useState(() => Date.now());
  const [summary, setSummary] = useState<ExpenseSummary | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const month = calendarMonth(anchor, calendar);

  useEffect(() => {
    let current = true;
    expenseSummary(month.start, month.end).then(
      (result) => {
        if (!current) return;
        setSummary(result);
        setError(null);
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [month.start, month.end]);

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <ExpensePageHeader
        title={t("expenses.dashboard.title")}
        description={t("expenses.dashboard.description")}
        actions={<MonthNav month={month} onChange={setAnchor} />}
      />
      {error || !summary ? (
        <ExpensePageStatus error={error} />
      ) : (
        <>
          <MoneyTotals
            guide={t("guide.expenses.totals")}
            totals={[
              { label: t("expenses.dashboard.paid"), value: summary.total },
              {
                label: t("expenses.dashboard.outstanding"),
                value: summary.outstanding,
                className: summary.outstanding > 0 ? OWED_CLASS : undefined,
              },
            ]}
          />
          <div className="grid gap-4 md:grid-cols-2">
            <SectionsCard summary={summary} />
            <OwedCard summary={summary} />
          </div>
          <RecentCard summary={summary} />
        </>
      )}
    </div>
  );
}

/** What was paid in each section, each linking to its page. */
function SectionsCard({ summary }: { summary: ExpenseSummary }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  const percent = new Intl.NumberFormat(language.code, { style: "percent", maximumFractionDigits: 0 });
  return (
    <Card data-guide={t("guide.expenses.sections")} data-guide-title={t("expenses.dashboard.bySection")}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <WalletIcon className="size-4 text-muted-foreground" />
          {t("expenses.dashboard.bySection")}
        </CardTitle>
      </CardHeader>
      <CardContent>
        <ul className="flex flex-col divide-y rounded-lg border">
          {summary.sections.map((section) => (
            <li key={section.section}>
              <Link
                to={SECTION_PAGES[section.section]}
                className="flex items-center gap-3 p-3 text-sm transition-colors outline-none hover:bg-accent focus-visible:bg-accent"
              >
                <span className="min-w-0 flex-1 truncate">{t(`expenses.dashboard.sections.${section.section}`)}</span>
                {summary.total > 0 && (
                  <span className="text-xs text-muted-foreground tabular-nums">{percent.format(section.total / summary.total)}</span>
                )}
                <span className="font-semibold tabular-nums">{formatMoney(section.total)}</span>
                <ChevronLeftIcon className="size-4 text-muted-foreground ltr:rotate-180" />
              </Link>
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}

/** The suppliers the clinic owes money, the most owed first. */
function OwedCard({ summary }: { summary: ExpenseSummary }) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  return (
    <Card data-guide={t("guide.expenses.owed")} data-guide-title={t("expenses.dashboard.owedSuppliers")}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <TruckIcon className="size-4 text-muted-foreground" />
          {t("expenses.dashboard.owedSuppliers")}
        </CardTitle>
        <CardDescription>{t("expenses.dashboard.owedDescription")}</CardDescription>
      </CardHeader>
      <CardContent>
        {summary.owedSuppliers.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("expenses.dashboard.nothingOwed")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {summary.owedSuppliers.map((supplier) => (
              <li key={supplier.supplierId} className="flex items-center gap-3 p-3 text-sm">
                <span className="min-w-0 flex-1 truncate">{supplier.supplierName}</span>
                <span className={cn("font-semibold tabular-nums", OWED_CLASS)}>{formatMoney(supplier.outstanding)}</span>
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

/** The latest payments in the month: expenses and invoice payments together. */
function RecentCard({ summary }: { summary: ExpenseSummary }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  return (
    <Card data-guide={t("guide.expenses.recent")} data-guide-title={t("expenses.dashboard.recent")}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <ReceiptIcon className="size-4 text-muted-foreground" />
          {t("expenses.dashboard.recent")}
        </CardTitle>
      </CardHeader>
      <CardContent>
        {summary.recent.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("expenses.dashboard.nothingPaid")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {summary.recent.map((payment) => (
              <li key={payment.id} className="flex items-start gap-3 p-3 text-sm">
                <div className="flex min-w-0 flex-1 flex-col gap-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-medium">{payment.title}</span>
                    <Badge variant="outline">{t(`expenses.dashboard.sections.${payment.section}`)}</Badge>
                    {payment.invoiceId && payment.invoiceNumber !== null && (
                      <Link
                        to="/expenses/invoices/$invoiceId"
                        params={{ invoiceId: payment.invoiceId }}
                        className="text-xs text-primary underline-offset-4 hover:underline"
                      >
                        {t("invoices.details.title", { number: payment.invoiceNumber.toLocaleString(language.code) })}
                      </Link>
                    )}
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" })} ·{" "}
                    {t(`payments.methods.${payment.method}`)}
                  </div>
                </div>
                <span className="font-semibold tabular-nums">{formatMoney(payment.amount)}</span>
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}
