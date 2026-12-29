import { useState } from "react";
import { DownloadIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { installSpeechModel, useSpeechModel } from "@/lib/speech-model";
import { useFormatSize } from "@/lib/use-format-size";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** Offers to download the speech model the server has; the download goes on when it is closed. */
export function SpeechModelDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t } = useTranslation();
  const formatSize = useFormatSize();
  const { installedVersion, offer, downloading } = useSpeechModel();
  const [error, setError] = useState<RustMessage | null>(null);
  if (!offer) return null;

  const busy = downloading !== null;

  async function install() {
    setError(null);
    try {
      await installSpeechModel();
      onClose();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => !next && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t(installedVersion ? "speechModel.updateTitle" : "speechModel.title")}</DialogTitle>
          <DialogDescription>
            {t(installedVersion ? "speechModel.updateDescription" : "speechModel.description", { size: formatSize(offer.size) })}
          </DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {busy && <p className="text-sm text-muted-foreground">{t("speechModel.background")}</p>}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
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
