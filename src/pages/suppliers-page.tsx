import { useEffect, useState } from "react";
import { ArchiveIcon, ArchiveRestoreIcon, LoaderCircleIcon, PencilIcon, PlusIcon, SearchIcon, TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { supplierBalances, type SupplierBalance } from "@/lib/invoices";
import { listSuppliers, setSupplierArchived, type Supplier } from "@/lib/suppliers";
import { useSyncStatus } from "@/lib/sync";
import { cn } from "@/lib/utils";
import { OWED_CLASS } from "@/components/expense-parts";
import { ExistingSupplierDialog } from "@/components/existing-supplier-dialog";
import { SupplierDetails } from "@/components/supplier-details";
import { SupplierDialog } from "@/components/supplier-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** What is open over the page. */
type Open =
  | { kind: "edit"; supplier?: Supplier }
  | { kind: "existing"; supplier: Supplier };

/**
 * /suppliers: the clinic's suppliers and outside collaborators. Their details are
 * shared with every clinic that uses the same one, so a supplier another clinic
 * added is offered while typing rather than typed again; what the
 * clinic owes each stays on this computer. Removing one only archives it here.
 */
export function SuppliersPage() {
  const { t } = useTranslation();
  const session = useSession();
  const [query, setQuery] = useState("");
  const [archived, setArchived] = useState(false);
  const [suppliers, setSuppliers] = useState<Supplier[] | null>(null);
  const [balances, setBalances] = useState<Map<string, SupplierBalance>>(new Map());
  const [error, setError] = useState<RustMessage | null>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const [version, setVersion] = useState(0);
  // Read again after each sync: the server may have refused a supplier, or another clinic changed one.
  const { lastSyncedAt } = useSyncStatus();
  const seeBalances = can(session, "expenses.view");

  useEffect(() => {
    let current = true;
    Promise.all([listSuppliers(query, archived), seeBalances ? supplierBalances() : []]).then(
      ([list, owed]) => {
        if (!current) return;
        setSuppliers(list);
        setBalances(new Map(owed.map((balance) => [balance.supplierId, balance])));
        setError(null);
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [query, archived, seeBalances, lastSyncedAt, version]);

  if (!session) return null;
  const manage = can(session, "suppliers.manage");
  const close = () => setOpen(null);
  const changed = () => {
    close();
    setVersion((n) => n + 1);
  };

  async function toggleArchived(supplier: Supplier) {
    setError(null);
    try {
      await setSupplierArchived(supplier.id, !supplier.archived);
      changed();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <Card className="w-full max-w-5xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle>{t("suppliers.title")}</CardTitle>
            <CardDescription>{t("suppliers.description")}</CardDescription>
          </div>
          {manage && (
            <Button onClick={() => setOpen({ kind: "edit" })}>
              <PlusIcon data-icon="inline-start" />
              {t("suppliers.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="relative min-w-48 flex-1">
            <SearchIcon className="pointer-events-none absolute inset-s-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="ps-8"
              type="search"
              placeholder={t("suppliers.filter")}
              aria-label={t("suppliers.filter")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <div className="flex items-center gap-2">
            <Switch id="suppliers-archived" checked={archived} onCheckedChange={setArchived} />
            <Label htmlFor="suppliers-archived" className="text-xs font-normal">
              {t("suppliers.showArchived")}
            </Label>
          </div>
        </div>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {suppliers === null ? (
          !error && (
            <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
              <LoaderCircleIcon className="size-4 animate-spin" />
              {t("patients.loading")}
            </p>
          )
        ) : suppliers.length === 0 ? (
          <p className="py-2 text-sm text-muted-foreground">
            {query.trim() ? t("patients.noResults") : archived ? t("suppliers.emptyArchived") : t("suppliers.empty")}
          </p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {suppliers.map((supplier) => (
              <SupplierRow
                key={supplier.id}
                supplier={supplier}
                balance={balances.get(supplier.id)}
                manage={manage}
                onEdit={() => setOpen({ kind: "edit", supplier })}
                onResolve={() => setOpen({ kind: "existing", supplier })}
                onArchive={() => toggleArchived(supplier)}
              />
            ))}
          </ul>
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
    </Card>
  );
}

function SupplierRow({
  supplier,
  balance,
  manage,
  onEdit,
  onResolve,
  onArchive,
}: {
  supplier: Supplier;
  /** What the clinic owes it; absent without invoices, or when the role may not see expenses. */
  balance?: SupplierBalance;
  manage: boolean;
  onEdit: () => void;
  onResolve: () => void;
  onArchive: () => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const rejected = supplier.syncState === "rejected";
  return (
    <li className="flex flex-col gap-2 p-3 text-sm">
      <div className="flex items-start gap-3">
        <SupplierDetails supplier={supplier}>
          <SyncBadge state={supplier.syncState} />
          {supplier.archived && <Badge variant="outline">{t("suppliers.archived")}</Badge>}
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
              aria-label={supplier.archived ? t("suppliers.restore") : t("suppliers.archive")}
              title={supplier.archived ? t("suppliers.restore") : t("suppliers.archive")}
              onClick={onArchive}
            >
              {supplier.archived ? <ArchiveRestoreIcon /> : <ArchiveIcon />}
            </Button>
          </div>
        )}
      </div>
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
