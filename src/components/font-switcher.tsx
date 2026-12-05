import { TypeIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { FONTS, useFont, type Font } from "@/theme/font";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";

/** Picks the font of Persian/Arabic text; the whole app follows at once. */
export function FontSwitcher() {
  const { t } = useTranslation();
  const { font, setFont } = useFont();

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="outline" size="sm" aria-label={t("font.label")} title={t("font.label")}>
          <TypeIcon data-icon="inline-start" />
          {t(`font.${font}`)}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuLabel>{t("font.label")}</DropdownMenuLabel>
        <DropdownMenuSeparator />
        <DropdownMenuRadioGroup value={font} onValueChange={(value) => setFont(value as Font)}>
          {FONTS.map((item) => (
            <DropdownMenuRadioItem key={item} value={item}>
              {t(`font.${item}`)}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
