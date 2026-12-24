import { useState, type ReactNode, type Ref } from "react";
import { SettingsIcon, SmartphoneIcon, UnplugIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { disconnectPhone } from "@/lib/mobile";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";

interface AssistantSettingsProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Another dialog takes over, so closing does not move the focus back to the button. */
  keepFocus: boolean;
  /** A phone is connected: the button shows it, so it is seen without opening the settings. */
  phone: boolean;
  triggerRef: Ref<HTMLButtonElement>;
  children: ReactNode;
}

/** The assistant's settings button and its dialog: the owner's switch, the balance and the connected phone. */
export function AssistantSettings({ open, onOpenChange, keepFocus, phone, triggerRef, children }: AssistantSettingsProps) {
  const { t } = useTranslation();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogTrigger asChild>
        <Button ref={triggerRef} size="sm" variant="outline">
          <SettingsIcon aria-hidden />
          {t("settings.title")}
          {phone && <SmartphoneIcon className="text-primary" role="img" aria-label={t("mobile.desktop.connected")} />}
        </Button>
      </DialogTrigger>
      <DialogContent
        aria-describedby={undefined}
        className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md"
        onCloseAutoFocus={(event) => keepFocus && event.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{t("assistant.title")}</DialogTitle>
        </DialogHeader>
        <div className="flex flex-col divide-y text-sm *:py-3 *:first:pt-0 *:last:pb-0">{children}</div>
      </DialogContent>
    </Dialog>
  );
}

/** Says that a phone is in the user's account, and ends that (mobile FR-31). */
export function PhoneRow() {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1" role="status">
      <span className="flex items-center gap-2">
        <SmartphoneIcon className="size-4 shrink-0 text-primary" aria-hidden />
        {t("mobile.desktop.connected")}
      </span>
      <Button
        size="sm"
        variant="outline"
        onClick={() => {
          setError(null);
          disconnectPhone().catch((e) => setError(toRustMessage(e)));
        }}
      >
        <UnplugIcon />
        {t("mobile.desktop.disconnect")}
      </Button>
      {error && <span className="text-destructive">{translateMessage(error)}</span>}
    </div>
  );
}
