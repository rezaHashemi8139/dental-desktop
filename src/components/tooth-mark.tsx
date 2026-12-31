import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import { cn } from "@/lib/utils";
import { isPatientRight, isUpper, parseTeeth, type Quadrant, type Tooth } from "@/lib/teeth";
import { Badge } from "@/components/ui/badge";

export const QUADRANT_KEYS = {
  1: "treatments.teeth.upperRight",
  2: "treatments.teeth.upperLeft",
  3: "treatments.teeth.lowerLeft",
  4: "treatments.teeth.lowerRight",
} as const satisfies Record<Quadrant, string>;

/** Quadrants as the doctor sees them, left to right: the upper ones, then the lower ones, the patient's right first. */
const CHART_ORDER: readonly Quadrant[] = [1, 2, 4, 3];

/** Formats a tooth's number in the current language's digits. */
export function useFormatToothNumber(): (position: number) => string {
  const { language } = useLanguage();
  return useMemo(() => new Intl.NumberFormat(language.code).format, [language.code]);
}

/** A tooth's full name, e.g. "Tooth 6, lower left", for tooltips and screen readers. */
export function useToothName(): (tooth: Tooth) => string {
  const { t } = useTranslation();
  const formatNumber = useFormatToothNumber();
  return (tooth) => t("treatments.teeth.name", { number: formatNumber(tooth.position), quadrant: t(QUADRANT_KEYS[tooth.quadrant]) });
}

/**
 * The teeth of one quadrant in Palmer notation: their numbers with a line under
 * them for upper teeth (over them for lower ones), and on their right for the
 * patient's right side (left for the left), the numbers growing away from that line.
 */
function QuadrantMark({ quadrant, positions }: { quadrant: Quadrant; positions: number[] }) {
  const formatNumber = useFormatToothNumber();
  const toothName = useToothName();
  const right = isPatientRight(quadrant);
  const ordered = [...positions].sort((a, b) => (right ? b - a : a - b));
  return (
    <span
      dir="ltr"
      className={cn(
        "inline-flex min-w-4 items-center justify-center gap-1 border-current px-1 leading-none tabular-nums",
        isUpper(quadrant) ? "border-b pb-px" : "border-t pt-px",
        right ? "border-r" : "border-l",
      )}
    >
      {ordered.map((position) => (
        <span key={position} title={toothName({ quadrant, position })}>
          {formatNumber(position)}
        </span>
      ))}
    </span>
  );
}

/** Teeth in Palmer notation, one mark per quadrant. */
export function ToothMarks({ teeth, className }: { teeth: Tooth[]; className?: string }) {
  return (
    <span dir="ltr" className={cn("inline-flex flex-wrap items-center gap-1.5", className)}>
      {CHART_ORDER.map((quadrant) => {
        const positions = teeth.filter((tooth) => tooth.quadrant === quadrant).map((tooth) => tooth.position);
        return positions.length > 0 && <QuadrantMark key={quadrant} quadrant={quadrant} positions={positions} />;
      })}
    </span>
  );
}

/** A treatment's teeth as a badge: in Palmer notation for FDI codes, otherwise as written. */
export function ToothBadge({ code }: { code: string }) {
  const { t } = useTranslation();
  const teeth = parseTeeth(code);
  if (!teeth) return <Badge variant="secondary">{t("treatments.toothLabel", { tooth: code })}</Badge>;
  return (
    <Badge variant="secondary">
      {t("treatments.fields.tooth")}
      <ToothMarks teeth={teeth} />
    </Badge>
  );
}
