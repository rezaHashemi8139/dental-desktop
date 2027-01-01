import type { ComponentProps, ReactNode } from "react";
import { Link, Outlet, type LinkProps } from "@tanstack/react-router";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { Session } from "@/auth/session";
import { can, canAny, useSession } from "@/auth/store";
import { useFormatMoney, useMoneyInWords } from "@/i18n/currency";
import { translateMessage, type RustMessage } from "@/i18n/message";
import type { InvoiceStatus } from "@/lib/invoices";
import { COLLEAGUE_PAYMENTS_PERMISSIONS, type Permission } from "@/lib/roles";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

/** The layout of every expenses page, under ExpensesSection's tabs. */
export const EXPENSE_PAGE_CLASS = "flex flex-col gap-4";

/**
 * The expenses pages' frame (src/router.tsx): the tabs, then the page. It stays
 * at the top of the page area, so switching tabs does not move them.
 */
export function ExpensesSection() {
  return (
    <div data-page-align="top" className="flex w-full max-w-5xl flex-col gap-4">
      <ExpensesNav />
      <Outlet />
    </div>
  );
}

/** Expenses and invoices: whoever recorded one, or a role that manages them all, may change it. */
export function canChangeExpense(session: Session, recordedBy: string) {
  return can(session, "expenses.record") && (recordedBy === session.userId || can(session, "expenses.manageAll"));
}

/** The expenses pages, as links under the sidebar's "Expenses", each shown to roles with one of its permissions. */
const PAGES: { to: LinkProps["to"]; label: "dashboard" | "running" | "invoices" | "colleagues"; permissions: Permission[] }[] = [
  { to: "/expenses", label: "dashboard", permissions: ["expenses.view"] },
  { to: "/expenses/running", label: "running", permissions: ["expenses.view"] },
  { to: "/expenses/invoices", label: "invoices", permissions: ["expenses.view"] },
  { to: "/expenses/colleagues", label: "colleagues", permissions: COLLEAGUE_PAYMENTS_PERMISSIONS },
];

function ExpensesNav() {
  const { t } = useTranslation();
  const session = useSession();
  return (
    <nav
      aria-label={t("expenses.nav.label")}
      className="flex flex-wrap gap-1 rounded-lg border bg-muted/30 p-1"
      data-guide={t("guide.expenses.nav")}
    >
      {PAGES.filter((page) => canAny(session, page.permissions)).map((page) => (
        <Button
          key={page.label}
          asChild
          variant="ghost"
          size="sm"
          className="data-[status=active]:bg-background data-[status=active]:text-foreground data-[status=active]:shadow-sm"
        >
          <Link to={page.to} activeOptions={{ exact: true }}>
            {t(`expenses.nav.${page.label}`)}
          </Link>
        </Button>
      ))}
    </nav>
  );
}

/** A page's title and description, with its actions beside them. */
export function ExpensePageHeader({ title, description, actions }: { title: string; description: string; actions?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-start gap-3">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <h1 className="text-lg font-semibold">{title}</h1>
        <p className="text-sm text-muted-foreground">{description}</p>
      </div>
      {actions && <div className="flex flex-wrap gap-2">{actions}</div>}
    </div>
  );
}

export interface MoneyTotal {
  label: string;
  value: number;
  className?: string;
}

/** Amounts side by side, e.g. invoiced, paid and remaining; with `words`, each also in words. */
export function MoneyTotals({
  totals,
  guide,
  words,
}: {
  totals: MoneyTotal[];
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  words?: boolean;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  return (
    <dl
      className="grid divide-x rounded-lg border bg-muted/30 rtl:divide-x-reverse"
      style={{ gridTemplateColumns: `repeat(${totals.length}, minmax(0, 1fr))` }}
      data-guide={guide}
      data-guide-title={t("guide.titles.totals")}
    >
      {totals.map((total) => (
        <div key={total.label} className="flex min-w-0 flex-col gap-1 p-3">
          <dt className="text-xs text-muted-foreground">{total.label}</dt>
          <dd className={cn("truncate text-sm font-semibold tabular-nums sm:text-base", total.className)}>
            {formatMoney(total.value)}
          </dd>
          {words && (
            <dd>
              <MoneyWords value={total.value} />
            </dd>
          )}
        </div>
      ))}
    </dl>
  );
}

/** An amount in words, small and faint, to read under its figure. */
export function MoneyWords({ value }: { value: number }) {
  const words = useMoneyInWords()(value);
  return words && <span className="block text-xs font-normal whitespace-normal text-muted-foreground/70">{words}</span>;
}

/** The colors of an amount still owed and of an amount paid. */
export const OWED_CLASS = "text-destructive";
export const PAID_CLASS = "text-emerald-700 dark:text-emerald-400";

/** The value of a list's "none" choice: a list item's value cannot be "". */
export const NO_CHOICE = "none";

/** What a page shows while its data loads, or why it could not be loaded. */
export function ExpensePageStatus({ error }: { error: RustMessage | null }) {
  const { t } = useTranslation();
  if (error) {
    return (
      <Alert variant="destructive" className="max-w-5xl">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }
  return (
    <p className="flex items-center gap-2 text-sm text-muted-foreground">
      <LoaderCircleIcon className="size-4 animate-spin" />
      {t("patients.loading")}
    </p>
  );
}

/** How each invoice status is shown. */
const STATUS_VARIANTS: Record<InvoiceStatus, ComponentProps<typeof Badge>["variant"]> = {
  canceled: "outline",
  unpaid: "destructive",
  partial: "secondary",
  paid: "default",
  overpaid: "secondary",
};

export function InvoiceStatusBadge({ status }: { status: InvoiceStatus }) {
  const { t } = useTranslation();
  return <Badge variant={STATUS_VARIANTS[status]}>{t(`invoices.statuses.${status}`)}</Badge>;
}
