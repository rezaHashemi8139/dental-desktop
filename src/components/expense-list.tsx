import { useEffect, useRef, useState } from "react";
import { LoaderCircleIcon, PencilIcon, SearchIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { listExpenses, type Expense, type ExpensePage } from "@/lib/expenses";
import { usePageSize } from "@/lib/page-size";
import { ListPagination } from "@/components/list-pagination";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

/** How long typing must pause before searching. */
const SEARCH_DELAY_MS = 250;

/**
 * The running costs, newest first and a page at a time, searched by
 * title, payee or notes, with the sum of all those found.
 */
export function ExpenseList({
  version,
  userName,
  canChange,
  onEdit,
  onDelete,
}: {
  /** Changes after each change of an expense, to load the list again. */
  version: number;
  userName: (id: string | null) => string | null;
  canChange: (expense: Expense) => boolean;
  onEdit: (expense: Expense) => void;
  onDelete: (expense: Expense) => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = usePageSize("expenses");
  const [list, setList] = useState<(ExpensePage & { page: number }) | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  // The query last searched: only typing waits before searching.
  const searched = useRef(query);

  useEffect(() => {
    let current = true;
    const timer = setTimeout(
      () => {
        searched.current = query;
        listExpenses({ query, page, pageSize }).then(
          (result) => {
            if (!current) return;
            const lastPage = Math.max(1, Math.ceil(result.total / result.pageSize));
            if (page > lastPage) {
              setPage(lastPage);
              return;
            }
            setList({ ...result, page });
            setError(null);
          },
          (e) => current && setError(toRustMessage(e)),
        );
      },
      query === searched.current ? 0 : SEARCH_DELAY_MS,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [query, page, pageSize, version]);

  return (
    <Card data-guide={t("guide.runningCosts.list")} data-guide-title={t("expenses.list.title")}>
      <CardHeader>
        <div className="flex flex-wrap items-center gap-3">
          <CardTitle className="flex-1">{t("expenses.list.title")}</CardTitle>
          {list && list.total > 0 && (
            <span className="text-sm text-muted-foreground">
              {t("expenses.list.sum")}: <span className="font-semibold text-foreground tabular-nums">{formatMoney(list.sum)}</span>
            </span>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="relative">
          <SearchIcon className="pointer-events-none absolute inset-s-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="ps-8"
            type="search"
            placeholder={t("expenses.list.search")}
            aria-label={t("expenses.list.search")}
            data-guide={t("guide.runningCosts.search")}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setPage(1);
            }}
          />
        </div>

        {error ? (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        ) : list === null ? (
          <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
            <LoaderCircleIcon className="size-4 animate-spin" />
            {t("patients.loading")}
          </p>
        ) : list.expenses.length === 0 ? (
          <p className="py-2 text-sm text-muted-foreground">
            {query.trim() ? t("patients.noResults") : t("expenses.list.empty")}
          </p>
        ) : (
          <>
            <ul className="flex flex-col divide-y rounded-lg border">
              {list.expenses.map((expense) => (
                <ExpenseRow
                  key={expense.id}
                  expense={expense}
                  recorder={userName(expense.recordedBy)}
                  canChange={canChange(expense)}
                  onEdit={() => onEdit(expense)}
                  onDelete={() => onDelete(expense)}
                />
              ))}
            </ul>
            <ListPagination
              page={list.page}
              pageSize={list.pageSize}
              total={list.total}
              shown={list.expenses.length}
              onPageChange={setPage}
              onPageSizeChange={setPageSize}
            />
          </>
        )}
      </CardContent>
    </Card>
  );
}

function ExpenseRow({
  expense,
  recorder,
  canChange,
  onEdit,
  onDelete,
}: {
  expense: Expense;
  recorder: string | null;
  canChange: boolean;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  // A disabled button shows no tooltip, so the reason sits on a wrapper.
  const notAllowed = canChange ? undefined : t("expenses.errors.notAllowed");
  return (
    <li className="flex items-start gap-3 p-3 text-sm">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{expense.title}</span>
          {expense.categoryName && <Badge variant="outline">{expense.categoryName}</Badge>}
          <Badge variant="secondary">{t(`payments.methods.${expense.method}`)}</Badge>
        </div>
        <div className="text-xs text-muted-foreground">
          {formatDate(expense.paidAt, { dateStyle: "medium", timeStyle: "short" })}
          {expense.payee && ` · ${t("expenses.paidTo", { name: expense.payee })}`}
          {" · "}
          {t("payments.recordedBy", { name: recorder ?? t("treatments.unknown") })}
        </div>
        {expense.reference && (
          <div className="text-xs text-muted-foreground">
            {t("payments.fields.reference")}:{" "}
            <span dir="ltr" className="font-mono">
              {expense.reference}
            </span>
          </div>
        )}
        {expense.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{expense.notes}</p>}
      </div>
      <span className="font-semibold tabular-nums">{formatMoney(expense.amount)}</span>
      <span title={notAllowed}>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("payments.edit")}
          title={canChange ? t("payments.edit") : undefined}
          disabled={!canChange}
          onClick={onEdit}
        >
          <PencilIcon />
        </Button>
      </span>
      <span title={notAllowed}>
        <Button
          variant="ghost"
          size="icon-sm"
          className="text-destructive"
          aria-label={t("payments.delete")}
          title={canChange ? t("payments.delete") : undefined}
          disabled={!canChange}
          onClick={onDelete}
        >
          <Trash2Icon />
        </Button>
      </span>
    </li>
  );
}
