import { PanelLeftCloseIcon, PanelLeftDashedIcon, PanelLeftOpenIcon, type LucideIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { SIDEBAR_MODES, useSidebar, type SidebarMode } from "@/lib/sidebar";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";

const ICONS: Record<SidebarMode, LucideIcon> = {
  auto: PanelLeftDashedIcon,
  open: PanelLeftOpenIcon,
  collapsed: PanelLeftCloseIcon,
};

/** In the header, above the sidebar's icons, so it takes no room from the sidebar. */
export function SidebarSwitcher() {
  const { t } = useTranslation();
  const { mode, setMode } = useSidebar();
  const Icon = ICONS[mode];

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("nav.sidebar.label")}
          title={t("nav.sidebar.label")}
          data-guide={t("guide.header.sidebar")}
        >
          <Icon className="rtl:-scale-x-100" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuRadioGroup value={mode} onValueChange={(value) => setMode(value as SidebarMode)}>
          {SIDEBAR_MODES.map((item) => {
            const ItemIcon = ICONS[item];
            return (
              <DropdownMenuRadioItem key={item} value={item}>
                <ItemIcon className="rtl:-scale-x-100" />
                {t(`nav.sidebar.${item}`)}
              </DropdownMenuRadioItem>
            );
          })}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
