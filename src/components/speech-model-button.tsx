import { useState } from "react";
import { DownloadIcon, LoaderCircleIcon, MicIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { installSpeechModel, useSpeechModel } from "@/lib/speech-model";
import { useFormatSize } from "@/lib/use-format-size";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";

/** The version whose dialog was already closed on this computer. */
const STORAGE_KEY = "speech-model-asked";
/** The one language the speech model knows (src-tauri/src/speech.rs). */
const SPEECH_LANGUAGE = "fa";

/**
 * Header button while the server has a speech model that is not on this computer. Its dialog opens by
 * itself once for each version, and offers to download it.
 */
export function SpeechModelButton() {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatSize = useFormatSize();
  const session = useSession();
  const { installedVersion, offer, downloading } = useSpeechModel();
  const [asked, setAsked] = useState(() => localStorage.getItem(STORAGE_KEY));
  const [opened, setOpened] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  if (!offer || !can(session, "ai.use") || language.code !== SPEECH_LANGUAGE) return null;

  const { version, size } = offer;
  const busy = downloading !== null;

  function setOpen(open: boolean) {
    setOpened(open);
    if (open) return;
    localStorage.setItem(STORAGE_KEY, version);
    setAsked(version);
  }

  async function install() {
    setError(null);
    try {
      await installSpeechModel();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <Dialog open={opened || asked !== version} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button variant="outline" size="sm">
          {busy ? <LoaderCircleIcon data-icon="inline-start" className="animate-spin" /> : <MicIcon data-icon="inline-start" />}
          {busy ? t("speechModel.downloading", { percent: downloading }) : t("speechModel.button")}
        </Button>
      </DialogTrigger>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t(installedVersion ? "speechModel.updateTitle" : "speechModel.title")}</DialogTitle>
          <DialogDescription>
            {t(installedVersion ? "speechModel.updateDescription" : "speechModel.description", { size: formatSize(size) })}
          </DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {busy && <p className="text-sm text-muted-foreground">{t("speechModel.background")}</p>}
        <DialogFooter>
          <Button variant="outline" onClick={() => setOpen(false)}>
            {t(busy ? "speechModel.close" : "speechModel.later")}
          </Button>
          <Button onClick={install} disabled={busy}>
            {busy ? <LoaderCircleIcon className="animate-spin" /> : <DownloadIcon data-icon="inline-start" />}
            {busy ? t("speechModel.downloading", { percent: downloading }) : t("speechModel.download")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
