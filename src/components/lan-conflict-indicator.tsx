import { useState } from "react";
import { GitCompareArrowsIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useConflictCount } from "@/lib/lan-share";
import { LanConflictsDialog } from "@/components/lan-conflicts-dialog";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

/**
 * Header button while something was changed differently on two of the clinic's
 * computers: everyone sees that it waits, those who may choose open it.
 */
export function LanConflictIndicator() {
  const { t } = useTranslation();
  const session = useSession();
  const count = useConflictCount();
  const [open, setOpen] = useState(false);
  const canChoose = can(session, "database.conflicts");
  if (count === 0 && !open) return null;

  const label = t("lanShare.conflicts.waiting", { count });
  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button variant="ghost" size="sm" aria-label={label} onClick={() => canChoose && setOpen(true)}>
            <GitCompareArrowsIcon className="text-orange-600 dark:text-orange-400" />
            <span className="tabular-nums">{count}</span>
          </Button>
        </TooltipTrigger>
        <TooltipContent side="bottom" align="end">
          <p className="font-medium">{label}</p>
          {!canChoose && <p className="opacity-80">{t("lanShare.conflicts.notAllowed")}</p>}
        </TooltipContent>
      </Tooltip>
      {canChoose && <LanConflictsDialog open={open} onOpenChange={setOpen} />}
    </>
  );
}
