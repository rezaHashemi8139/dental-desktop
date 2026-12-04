import { useEffect, useState } from "react";
import { LoaderCircleIcon, PencilIcon, ReplaceIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { findExistingSupplier, replaceWithExistingSupplier, type FoundSupplier, type Supplier } from "@/lib/suppliers";
import { SupplierDetails } from "@/components/supplier-details";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * A supplier the server refused because it already has the same one: shows that
 * one, and either uses it instead (the refused supplier's invoices move to it)
 * or lets the refused one be edited so it is no longer the same.
 */
export function ExistingSupplierDialog({
  supplier,
  onClose,
  onReplaced,
  onEdit,
}: {
  /** The refused supplier; the dialog is open while it is set. */
  supplier: Supplier | null;
  onClose: () => void;
  onReplaced: () => void;
  onEdit: (supplier: Supplier) => void;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open={supplier !== null} onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("suppliers.existing.title")}</DialogTitle>
          <DialogDescription>{supplier?.rejection && translateMessage(supplier.rejection)}</DialogDescription>
        </DialogHeader>
        {supplier && <ExistingSupplier supplier={supplier} onReplaced={onReplaced} onEdit={() => onEdit(supplier)} />}
      </DialogContent>
    </Dialog>
  );
}

function ExistingSupplier({
  supplier,
  onReplaced,
  onEdit,
}: {
  supplier: Supplier;
  onReplaced: () => void;
  onEdit: () => void;
}) {
  const { t } = useTranslation();
  const [existing, setExisting] = useState<FoundSupplier | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [replacing, setReplacing] = useState(false);

  useEffect(() => {
    let current = true;
    findExistingSupplier(supplier.id).then(
      (found) => current && setExisting(found),
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [supplier.id]);

  async function replace() {
    if (!existing) return;
    setReplacing(true);
    setError(null);
    try {
      await replaceWithExistingSupplier(supplier.id, existing);
      onReplaced();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setReplacing(false);
    }
  }

  return (
    <>
      {existing ? (
        <div className="flex flex-col gap-2">
          <p className="text-sm">{t("suppliers.existing.found")}</p>
          <div className="rounded-lg border p-3 text-sm">
            <SupplierDetails supplier={existing} />
          </div>
          <p className="text-xs text-muted-foreground">{t("suppliers.existing.useHint")}</p>
        </div>
      ) : (
        !error && (
          <p className="flex items-center gap-2 text-sm text-muted-foreground">
            <LoaderCircleIcon className="size-4 animate-spin" />
            {t("suppliers.existing.loading")}
          </p>
        )
      )}
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <DialogFooter>
        <Button variant="outline" onClick={onEdit} disabled={replacing}>
          <PencilIcon data-icon="inline-start" />
          {t("suppliers.existing.editMine")}
        </Button>
        <Button onClick={replace} disabled={!existing || replacing}>
          {replacing ? <LoaderCircleIcon className="animate-spin" /> : <ReplaceIcon data-icon="inline-start" />}
          {t("suppliers.existing.use")}
        </Button>
      </DialogFooter>
    </>
  );
}
