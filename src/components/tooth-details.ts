import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import { eruptionOf, findingsOf, isWisdomTooth, type ToothFinding, type ToothState, type ToothStatus } from "@/lib/tooth-state";

/** The colour that marks a finding or status on the buttons and the row of teeth. */
export const TOOTH_MARK_CLASSES: Record<ToothFinding | Exclude<ToothStatus, "present">, string> = {
  caries: "bg-[#5b3a22] dark:bg-[#a4744f]",
  filled: "bg-[#6f8a97]",
  rootCanal: "bg-[#e2785f]",
  crown: "bg-[#d9a93f]",
  implant: "bg-[#55707b] dark:bg-[#7d9ba7]",
  missing: "bg-[#c2484f]",
  absent: "bg-[#8fa9ad]",
};

/** What is marked with a colour about a tooth: its findings, or that it is not there. */
export function toothMarks(tooth: ToothState): (keyof typeof TOOTH_MARK_CLASSES)[] {
  return tooth.status === "present" ? findingsOf(tooth) : [tooth.status];
}

/** What is recorded about a tooth in words, e.g. "Impacted, Caries"; "" for nothing. A tilt alone has no name. */
export function useToothSummary(): (tooth: ToothState) => string {
  const { t } = useTranslation();
  return (tooth) => {
    const parts: string[] = findingsOf(tooth).map((finding) => t(`patients.teeth.findings.${finding}`));
    if (tooth.status !== "present") parts.unshift(t(`patients.teeth.status.${tooth.status}`));
    else if (eruptionOf(tooth) !== "full" || isWisdomTooth(tooth.number)) {
      parts.unshift(t(`patients.teeth.eruption.${eruptionOf(tooth)}`));
    }
    return parts.join(t("roles.editor.listSeparator"));
  };
}

/** Formats a tooth's tilts and depth, and shares of a whole, in the current language. */
export function useMeasureFormats() {
  const { language } = useLanguage();
  return useMemo(() => {
    const format = (options: Intl.NumberFormatOptions) => new Intl.NumberFormat(language.code, options).format;
    return {
      degrees: format({ style: "unit", unit: "degree", unitDisplay: "narrow" }),
      millimetres: format({ style: "unit", unit: "millimeter" }),
      percent: format({ style: "percent" }),
    };
  }, [language.code]);
}
