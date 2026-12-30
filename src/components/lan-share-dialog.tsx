import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { decideShare, useSharedComputers, type SharedComputer } from "@/lib/lan-share";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";

/** The clinic's other computers, each with whether this one keeps its database the same as theirs. */
export function LanShareDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useTranslation();
  const { data: computers, error: readError } = useSharedComputers(open);
  const [changeError, setChangeError] = useState<RustMessage | null>(null);
  const error = changeError ?? readError;

  function change(computer: SharedComputer, accept: boolean) {
    setChangeError(null);
    decideShare(computer.installationId, accept).catch((e) => setChangeError(toRustMessage(e)));
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("lanShare.title")}</DialogTitle>
          <DialogDescription>{t("lanShare.explanation")}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {computers?.length === 0 && <p className="text-sm text-muted-foreground">{t("lanShare.empty")}</p>}
        {!!computers?.length && (
          <ul className="flex flex-col divide-y rounded-lg border">
            {computers.map((computer) => (
              <ComputerRow key={computer.installationId} computer={computer} onChange={(accept) => change(computer, accept)} />
            ))}
          </ul>
        )}
      </DialogContent>
    </Dialog>
  );
}

function ComputerRow({ computer, onChange }: { computer: SharedComputer; onChange: (accept: boolean) => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <li className="flex items-center gap-3 p-3 text-sm">
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate font-medium">
          {computer.computerName}
          {computer.fullName && <span className="font-normal text-muted-foreground"> ({computer.fullName})</span>}
        </span>
        <span className="text-xs text-muted-foreground">{t(`lanShare.state.${computer.state}`)}</span>
        {computer.lastSyncedAt > 0 && (
          <span className="text-xs text-muted-foreground">
            {t("sync.lastSyncedAt", { time: formatDate(computer.lastSyncedAt * 1000, { dateStyle: "medium", timeStyle: "short" }) })}
          </span>
        )}
      </div>
      <Switch
        aria-label={t("lanShare.switch", { computer: computer.computerName })}
        checked={computer.state !== "undecided" && computer.state !== "declined"}
        onCheckedChange={onChange}
      />
    </li>
  );
}
