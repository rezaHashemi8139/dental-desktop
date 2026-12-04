import { useEffect, useState } from "react";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { addFoundSupplier, searchSuppliers, SUPPLIER_SEARCH_MIN, type FoundSupplier, type Supplier } from "@/lib/suppliers";
import { SupplierDetails } from "@/components/supplier-details";
import { Badge } from "@/components/ui/badge";

/** How long typing must pause before asking the server. */
const SEARCH_DELAY_MS = 400;

/**
 * Suppliers other clinics added that match what is being typed (`query`), the
 * nearest first, to pick instead of typing the supplier again. Shows nothing
 * while there are none, offline, or if the search fails.
 */
export function SupplierSuggestions({ query, onAdded }: { query: string; onAdded: (supplier: Supplier) => void }) {
  const { t } = useTranslation();
  const [found, setFound] = useState<{ query: string; suppliers: FoundSupplier[] } | null>(null);
  const [adding, setAdding] = useState<string | null>(null);
  const typed = query.trim();
  const longEnough = [...typed].length >= SUPPLIER_SEARCH_MIN;

  useEffect(() => {
    if (!longEnough) return;
    let current = true;
    const timer = setTimeout(() => {
      searchSuppliers(typed, 1).then(
        (result) => current && setFound({ query: typed, suppliers: result.suppliers }),
        () => current && setFound(null),
      );
    }, SEARCH_DELAY_MS);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [typed, longEnough]);

  async function add(supplier: FoundSupplier) {
    setAdding(supplier.id);
    try {
      onAdded(await addFoundSupplier(supplier));
    } catch {
      setFound(null);
    } finally {
      setAdding(null);
    }
  }

  const suppliers = longEnough && found?.query === typed ? found.suppliers : [];
  if (suppliers.length === 0) return null;
  return (
    <ul aria-label={t("suppliers.suggestions")} className="flex max-h-60 flex-col divide-y overflow-y-auto rounded-lg border">
      {suppliers.map((supplier) => (
        <li key={supplier.id}>
          <button
            type="button"
            disabled={adding !== null}
            onClick={() => add(supplier)}
            className="flex w-full items-start gap-3 p-3 text-start text-sm transition-colors outline-none hover:bg-accent focus-visible:bg-accent disabled:opacity-60"
          >
            <SupplierDetails supplier={supplier}>
              {supplier.sameCity ? (
                <Badge variant="secondary">{t("suppliers.sameCity")}</Badge>
              ) : (
                supplier.sameProvince && <Badge variant="outline">{t("suppliers.sameProvince")}</Badge>
              )}
            </SupplierDetails>
            {adding === supplier.id && <LoaderCircleIcon className="size-4 animate-spin" />}
          </button>
        </li>
      ))}
    </ul>
  );
}
