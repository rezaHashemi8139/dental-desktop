import type { ReactNode } from "react";
import { MapPinIcon, PhoneIcon, SmartphoneIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { FoundSupplier, Supplier } from "@/lib/suppliers";
import { Badge } from "@/components/ui/badge";

/** A supplier's name, kind, phone numbers and place, with `children` (badges) beside the name. */
export function SupplierDetails({ supplier, children }: { supplier: Supplier | FoundSupplier; children?: ReactNode }) {
  const { t } = useTranslation();
  const place = [supplier.cityName, supplier.provinceName, supplier.address].filter(Boolean).join(" · ");
  return (
    <div className="flex min-w-0 flex-1 flex-col gap-1">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{supplier.name}</span>
        <Badge variant="outline">{t(`suppliers.kinds.${supplier.kind}`)}</Badge>
        {children}
      </div>
      {(supplier.mobile || supplier.landline) && (
        <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
          {supplier.mobile && (
            <span className="flex items-center gap-1">
              <SmartphoneIcon className="size-3.5" />
              <bdi dir="ltr" className="tabular-nums">
                {supplier.mobile}
              </bdi>
            </span>
          )}
          {supplier.landline && (
            <span className="flex items-center gap-1">
              <PhoneIcon className="size-3.5" />
              <bdi dir="ltr" className="tabular-nums">
                {supplier.landline}
              </bdi>
            </span>
          )}
        </div>
      )}
      {place && (
        <div className="flex items-start gap-1 text-xs text-muted-foreground">
          <MapPinIcon className="mt-0.5 size-3.5 shrink-0" />
          <span>{place}</span>
        </div>
      )}
    </div>
  );
}
