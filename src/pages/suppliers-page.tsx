import { useEffect, useRef, useState } from "react";
import { LoaderCircleIcon, PencilIcon, PlusIcon, SearchIcon, StickyNoteIcon, Trash2Icon, TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { supplierBalances, type SupplierBalance } from "@/lib/invoices";
import { usePageSize } from "@/lib/page-size";
import { deleteSupplier, supplierPage, type Supplier, type SupplierPage } from "@/lib/suppliers";
import { useDataRevision } from "@/lib/sync";
import { cn } from "@/lib/utils";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { OWED_CLASS } from "@/components/expense-parts";
import { ExistingSupplierDialog } from "@/components/existing-supplier-dialog";
import { ListPagination } from "@/components/list-pagination";
import { SupplierDetails } from "@/components/supplier-details";
import { SupplierDialog } from "@/components/supplier-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

/** How long typing must pause before searching. */
const SEARCH_DELAY_MS = 250;

/** What is open over the page. */
type Open = { kind: "edit"; supplier?: Supplier } | { kind: "existing"; supplier: Supplier };

/**
 * /suppliers: the clinic's suppliers and outside collaborators, by name and a page
 * at a time. Their details are shared with every clinic that uses the same one, so
 * a supplier another clinic added is offered while typing rather than typed again;
 * what the clinic owes each stays on this computer. A supplier with invoices
 * cannot be deleted.
 */
export function SuppliersPage() {
  const { t } = useTranslation();
  const session = useSession();
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = usePageSize("suppliers");
  // The page shown, with its number: `page` moves first, while the next one loads.
  const [list, setList] = useState<(SupplierPage & { page: number }) | null>(null);
  const [balances, setBalances] = useState<Map<string, SupplierBalance>>(new Map());
  const [error, setError] = useState<RustMessage | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  const [version, setVersion] = useState(0);
  // Read again after each sync: the server may have refused a supplier, or another clinic changed one.
  const dataRevision = useDataRevision();
  const seeBalances = can(session, "expenses.view");
  // The query last searched: only typing waits before searching, turning a page does not.
  const searched = useRef(query);

  useEffect(() => {
    let current = true;
    const timer = setTimeout(
      () => {
        searched.current = query;
        Promise.all([supplierPage(query, page, pageSize), seeBalances ? supplierBalances() : []]).then(
          ([result, owed]) => {
            if (!current) return;
            // The list shrank (e.g. after deleting) and this page is past its end: show the last one.
            const lastPage = Math.max(1, Math.ceil(result.total / result.pageSize));
            if (page > lastPage) {
              setPage(lastPage);
              return;
            }
            setList({ ...result, page });
            setBalances(new Map(owed.map((balance) => [balance.supplierId, balance])));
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
  }, [query, page, pageSize, seeBalances, dataRevision, version]);

  if (!session) return null;
  const manage = can(session, "suppliers.manage");
  const close = () => setOpen(null);
  const changed = () => {
    close();
    setConfirm(null);
    setVersion((n) => n + 1);
  };
  const askDelete = (supplier: Supplier) =>
    setConfirm({
      title: t("suppliers.deleteDialog.title"),
      description: t("suppliers.deleteDialog.description", { name: supplier.name }),
      confirm: t("payments.deleteDialog.confirm"),
      action: () => deleteSupplier(supplier.id),
    });

  return (
    <Card className="w-full max-w-5xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle>{t("suppliers.title")}</CardTitle>
            <CardDescription>{t("suppliers.description")}</CardDescription>
          </div>
          {manage && (
            <Button onClick={() => setOpen({ kind: "edit" })} data-guide={t("guide.suppliers.add")}>
              <PlusIcon data-icon="inline-start" />
              {t("suppliers.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="relative">
          <SearchIcon className="pointer-events-none absolute inset-s-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="ps-8"
            type="search"
            placeholder={t("suppliers.filter")}
            aria-label={t("suppliers.filter")}
            data-guide={t("guide.suppliers.search")}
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
        ) : list.suppliers.length === 0 ? (
          <p className="py-2 text-sm text-muted-foreground">{query.trim() ? t("patients.noResults") : t("suppliers.empty")}</p>
        ) : (
          <>
            <ul
              className="flex flex-col divide-y rounded-lg border"
              data-guide={t("guide.suppliers.list")}
              data-guide-title={t("suppliers.title")}
            >
              {list.suppliers.map((supplier) => (
                <SupplierRow
                  key={supplier.id}
                  supplier={supplier}
                  balance={balances.get(supplier.id)}
                  manage={manage}
                  onEdit={() => setOpen({ kind: "edit", supplier })}
                  onResolve={() => setOpen({ kind: "existing", supplier })}
                  onDelete={() => askDelete(supplier)}
                />
              ))}
            </ul>
            <ListPagination
              page={list.page}
              pageSize={list.pageSize}
              total={list.total}
              shown={list.suppliers.length}
              onPageChange={setPage}
              onPageSizeChange={setPageSize}
            />
          </>
        )}
      </CardContent>

      <SupplierDialog
        open={open?.kind === "edit"}
        onOpenChange={(next) => !next && close()}
        supplier={open?.kind === "edit" ? open.supplier : undefined}
        onSaved={changed}
      />
      <ExistingSupplierDialog
        supplier={open?.kind === "existing" ? open.supplier : null}
        onClose={close}
        onReplaced={changed}
        onEdit={(supplier) => setOpen({ kind: "edit", supplier })}
      />
      <ConfirmDialog request={confirm} onClose={() => setConfirm(null)} onDone={changed} />
    </Card>
  );
}

function SupplierRow({
  supplier,
  balance,
  manage,
  onEdit,
  onResolve,
  onDelete,
}: {
  supplier: Supplier;
  /** What the clinic owes it; absent without invoices, or when the role may not see expenses. */
  balance?: SupplierBalance;
  manage: boolean;
  onEdit: () => void;
  onResolve: () => void;
  onDelete: () => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const rejected = supplier.syncState === "rejected";
  return (
    <li className="flex flex-col gap-2 p-3 text-sm">
      <div className="flex items-start gap-3">
        <SupplierDetails supplier={supplier}>
          <SyncBadge state={supplier.syncState} />
        </SupplierDetails>
        {balance && balance.outstanding > 0 && (
          <span className="flex flex-col items-end gap-0.5">
            <span className="text-xs text-muted-foreground">{t("suppliers.owed")}</span>
            <span className={cn("font-semibold tabular-nums", OWED_CLASS)}>{formatMoney(balance.outstanding)}</span>
          </span>
        )}
        {manage && (
          <div className="flex items-center gap-1">
            <Button variant="ghost" size="icon-sm" aria-label={t("payments.edit")} title={t("payments.edit")} onClick={onEdit}>
              <PencilIcon />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              className="text-destructive"
              aria-label={t("payments.delete")}
              title={t("payments.delete")}
              onClick={onDelete}
            >
              <Trash2Icon />
            </Button>
          </div>
        )}
      </div>
      {supplier.notes && (
        <p className="flex items-start gap-1 text-xs whitespace-pre-line text-muted-foreground">
          <StickyNoteIcon className="mt-0.5 size-3.5 shrink-0" />
          {supplier.notes}
        </p>
      )}
      {rejected && supplier.rejection && (
        <Alert variant="destructive">
          <TriangleAlertIcon />
          <AlertDescription className="flex flex-wrap items-center gap-2">
            <span className="flex-1">{translateMessage(supplier.rejection)}</span>
            {manage && (
              <Button size="sm" variant="outline" onClick={supplier.existingId ? onResolve : onEdit}>
                {supplier.existingId ? t("suppliers.resolve") : t("suppliers.fix")}
              </Button>
            )}
          </AlertDescription>
        </Alert>
      )}
    </li>
  );
}
