import { useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "@tanstack/react-router";
import { LoaderCircleIcon, PlusIcon, SearchIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { listInvoices, type InvoicePage } from "@/lib/invoices";
import { usePageSize } from "@/lib/page-size";
import { cn } from "@/lib/utils";
import {
  EXPENSE_PAGE_CLASS,
  ExpensePageHeader,
  InvoiceStatusBadge,
  OWED_CLASS,
} from "@/components/expense-parts";
import { DiscountedAmount } from "@/components/discounted-amount";
import { InvoiceDialog } from "@/components/invoice-dialog";
import { ListPagination } from "@/components/list-pagination";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** How long typing must pause before searching. */
const SEARCH_DELAY_MS = 250;

/**
 * /expenses/invoices: suppliers' invoices of medical supplies and of work done
 * outside the clinic, such as by labs, newest first, with what is paid and still
 * owed on each. A row opens the invoice. Stored on this computer only.
 */
export function InvoicesPage() {
  const { t } = useTranslation();
  const session = useSession();
  const navigate = useNavigate();
  const [query, setQuery] = useState("");
  const [openOnly, setOpenOnly] = useState(false);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = usePageSize("invoices");
  const [list, setList] = useState<(InvoicePage & { page: number }) | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [adding, setAdding] = useState(false);
  const searched = useRef(query);
  // Recording an invoice also needs its supplier, picked from the clinic's suppliers.
  const canAdd = can(session, "expenses.record") && can(session, "suppliers.view");

  useEffect(() => {
    let current = true;
    const timer = setTimeout(
      () => {
        searched.current = query;
        listInvoices({ query, openOnly, page, pageSize }).then(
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
  }, [query, openOnly, page, pageSize]);

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <ExpensePageHeader
        title={t("invoices.title")}
        description={t("invoices.description")}
        actions={
          canAdd && (
            <Button onClick={() => setAdding(true)} data-guide={t("guide.invoices.add")}>
              <PlusIcon data-icon="inline-start" />
              {t("invoices.add")}
            </Button>
          )
        }
      />

      <Card>
        <CardContent className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center gap-3">
            <div className="relative min-w-48 flex-1">
              <SearchIcon className="pointer-events-none absolute inset-s-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="ps-8"
                type="search"
                placeholder={t("invoices.search")}
                aria-label={t("invoices.search")}
                data-guide={t("guide.invoices.search")}
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setPage(1);
                }}
              />
            </div>
            <div className="flex items-center gap-2" data-guide={t("guide.invoices.openOnly")}>
              <Switch
                id="invoices-open"
                checked={openOnly}
                onCheckedChange={(checked) => {
                  setOpenOnly(checked);
                  setPage(1);
                }}
              />
              <Label htmlFor="invoices-open" className="text-xs font-normal">
                {t("invoices.openOnly")}
              </Label>
            </div>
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
          ) : list.invoices.length === 0 ? (
            <p className="py-2 text-sm text-muted-foreground">
              {query.trim() || openOnly ? t("patients.noResults") : t("invoices.empty")}
            </p>
          ) : (
            <>
              <InvoiceTable
                list={list}
                onOpen={(id) => navigate({ to: "/expenses/invoices/$invoiceId", params: { invoiceId: id } })}
              />
              <ListPagination
                page={list.page}
                pageSize={list.pageSize}
                total={list.total}
                shown={list.invoices.length}
                onPageChange={setPage}
                onPageSizeChange={setPageSize}
              />
            </>
          )}
        </CardContent>
      </Card>

      <InvoiceDialog
        open={adding}
        onOpenChange={setAdding}
        onSaved={(invoice) => navigate({ to: "/expenses/invoices/$invoiceId", params: { invoiceId: invoice.id } })}
      />
    </div>
  );
}

function InvoiceTable({ list, onOpen }: { list: InvoicePage; onOpen: (id: string) => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  return (
    <div className="overflow-x-auto rounded-lg border" data-guide={t("guide.invoices.list")} data-guide-title={t("invoices.title")}>
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b bg-muted/50 text-xs text-muted-foreground">
            <th className="px-3 py-2 text-start font-normal">{t("invoices.columns.number")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("invoices.columns.supplier")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("invoices.fields.issuedOn")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("invoices.totals.total")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("invoices.totals.remaining")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("invoices.columns.status")}</th>
          </tr>
        </thead>
        <tbody className="divide-y">
          {list.invoices.map((invoice) => (
            <tr
              key={invoice.id}
              // The whole row opens the invoice; the number is the link for the keyboard.
              onClick={() => onOpen(invoice.id)}
              className="cursor-pointer transition-colors hover:bg-accent"
            >
              <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">
                <Link
                  to="/expenses/invoices/$invoiceId"
                  params={{ invoiceId: invoice.id }}
                  className="rounded-sm font-medium outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
                >
                  {invoice.number.toLocaleString(language.code)}
                </Link>
              </td>
              <td className="max-w-0 truncate px-3 py-2.5">{invoice.supplierName}</td>
              <td className="px-3 py-2.5 whitespace-nowrap">{formatDate(invoice.issuedAt, { dateStyle: "medium" })}</td>
              <td className="px-3 py-2.5 text-end">
                <DiscountedAmount before={invoice.subtotal} discount={invoice.discount} total={invoice.total} />
              </td>
              <td
                className={cn(
                  "px-3 py-2.5 text-end whitespace-nowrap tabular-nums",
                  invoice.status !== "canceled" && invoice.remaining > 0 && OWED_CLASS,
                )}
              >
                {formatMoney(invoice.status === "canceled" ? 0 : invoice.remaining)}
              </td>
              <td className="px-3 py-2.5 whitespace-nowrap">
                <InvoiceStatusBadge status={invoice.status} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
