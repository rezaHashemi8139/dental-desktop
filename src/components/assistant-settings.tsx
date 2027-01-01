import { createContext, useContext, useState, type ReactNode, type Ref } from "react";
import { open as openFile } from "@tauri-apps/plugin-dialog";
import { FileUpIcon, SettingsIcon, SmartphoneIcon, UnplugIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { disconnectPhone, sendFileToPhone } from "@/lib/mobile";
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

/** Closes the settings, for a row whose action goes on outside them. */
const CloseSettings = createContext<() => void>(() => {});

/** The assistant's settings button and its dialog: the owner's switch, the balance and the connected phone. */
export function AssistantSettings({ open, onOpenChange, keepFocus, phone, triggerRef, children }: AssistantSettingsProps) {
  const { t } = useTranslation();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogTrigger asChild>
        <Button
          ref={triggerRef}
          size="sm"
          variant="outline"
          data-guide={t("guide.assistant.settings")}
          data-guide-title={t("settings.title")}
        >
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
        <CloseSettings value={() => onOpenChange(false)}>
          <div className="flex flex-col divide-y text-sm *:py-3 *:first:pt-0 *:last:pb-0">{children}</div>
        </CloseSettings>
      </DialogContent>
    </Dialog>
  );
}

/** Says that a phone is in the user's account, sends it a file, and ends the connection (mobile FR-31). */
export function PhoneRow() {
  const { t } = useTranslation();
  const session = useSession();
  const closeSettings = useContext(CloseSettings);
  const [error, setError] = useState<RustMessage | null>(null);

  async function sendFile() {
    setError(null);
    try {
      const path = await openFile({ title: t("mobile.files.sendToPhone"), multiple: false });
      if (!path) return;
      await sendFileToPhone(path);
      // How it goes on is shown over the page (phone-files.tsx).
      closeSettings();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1" role="status">
      <span className="flex items-center gap-2">
        <SmartphoneIcon className="size-4 shrink-0 text-primary" aria-hidden />
        {t("mobile.desktop.connected")}
      </span>
      <span className="flex flex-wrap gap-2">
        {can(session, "mobile.files") && (
          <Button size="sm" variant="outline" onClick={() => void sendFile()}>
            <FileUpIcon />
            {t("mobile.files.sendToPhone")}
          </Button>
        )}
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
      </span>
      {error && <span className="text-destructive">{translateMessage(error)}</span>}
    </div>
  );
}
