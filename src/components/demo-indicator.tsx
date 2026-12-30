import { FlaskConicalIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/components/ui/badge";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

/** In the header of the demo, in place of the server's indicators: says what it is. */
export function DemoIndicator() {
  const { t } = useTranslation();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Badge role="status" tabIndex={0} aria-label={t("demo.status")} className="bg-yellow-400 text-black">
          <FlaskConicalIcon />
          {t("demo.badge")}
        </Badge>
      </TooltipTrigger>
      <TooltipContent side="bottom">{t("demo.status")}</TooltipContent>
    </Tooltip>
  );
}
