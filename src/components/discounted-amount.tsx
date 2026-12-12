import { useTranslation } from "react-i18next";
import { useFormatMoney } from "@/i18n/currency";
import { cn } from "@/lib/utils";

/**
 * An amount owed (`total`); with a discount, also the amount before it, struck
 * through, and the discount taken off, small and faint below.
 */
export function DiscountedAmount({
  before,
  discount,
  total,
  className,
}: {
  before: number;
  discount: number;
  total: number;
  className?: string;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  return (
    <span className={cn("flex flex-col items-end whitespace-nowrap tabular-nums", className)}>
      <span>{formatMoney(total)}</span>
      {discount > 0 && (
        <span className="text-xs font-normal text-muted-foreground">
          <s>{formatMoney(before)}</s> · {t("currency.discountOf", { amount: formatMoney(discount) })}
        </span>
      )}
    </span>
  );
}
