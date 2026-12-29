import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import { fileSize } from "@/lib/file-size";

/** A size in bytes as text, such as "2.4 MB". */
export function useFormatSize(): (bytes: number) => string {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return (bytes) => {
    const { n, unit, decimals } = fileSize(bytes);
    return t(`mobile.files.${unit}`, { n: new Intl.NumberFormat(language.code, { maximumFractionDigits: decimals }).format(n) });
  };
}
