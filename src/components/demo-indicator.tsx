import { useState } from "react";
import { useRouter } from "@tanstack/react-router";
import { FlaskConicalIcon, LogOutIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { leaveDemo } from "@/auth/demo";
import { setSession } from "@/auth/store";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

/** In the header during demo mode, in place of the server's indicators: says so, and leads out of it. */
export function DemoIndicator() {
  const { t } = useTranslation();
  const router = useRouter();
  const [request, setRequest] = useState<ConfirmRequest | null>(null);

  async function leave() {
    await leaveDemo();
    // Clear first: the /login guard sends logged-in users back to /home.
    setSession(null);
    await router.navigate({ to: "/login", replace: true });
    await router.invalidate();
  }

  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <Badge role="status" tabIndex={0} aria-label={t("demo.status")} className="bg-yellow-400 text-black">
            <FlaskConicalIcon />
            {t("demo.badge")}
          </Badge>
        </TooltipTrigger>
        <TooltipContent side="bottom">{t("demo.status")}</TooltipContent>
      </Tooltip>
      <Button
        variant="outline"
        size="icon-sm"
        aria-label={t("demo.leave.button")}
        title={t("demo.leave.button")}
        onClick={() =>
          setRequest({
            title: t("demo.leave.title"),
            description: t("demo.leave.description"),
            confirm: t("demo.leave.button"),
            action: leave,
          })
        }
      >
        <LogOutIcon />
      </Button>
      <ConfirmDialog request={request} onClose={() => setRequest(null)} onDone={() => setRequest(null)} />
    </>
  );
}
