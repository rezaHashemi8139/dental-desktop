import { Link } from "@tanstack/react-router";
import { SmartphoneIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { usePhoneName, usePhones } from "@/lib/use-phones";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

/** Header icon while a phone is connected to the user's account, faded while it is away; opens the user's phones. */
export function PhoneIndicator() {
  const { t } = useTranslation();
  const phoneName = usePhoneName();
  const phone = usePhones().phones?.find((phone) => phone.connection);
  if (!phone) return null;

  const online = phone.connection === "online";
  const label = t(online ? "mobile.phones.connected" : "mobile.phones.connectedAway", { phone: phoneName(phone) });
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button asChild variant="ghost" size="sm">
          <Link to="/phones" aria-label={label} data-guide={t("guide.header.phone")} data-guide-title={t("mobile.phones.title")}>
            <SmartphoneIcon className={online ? "text-primary" : "opacity-50"} />
          </Link>
        </Button>
      </TooltipTrigger>
      <TooltipContent side="bottom" align="end">
        {label}
      </TooltipContent>
    </Tooltip>
  );
}
