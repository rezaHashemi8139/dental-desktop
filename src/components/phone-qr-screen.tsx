import { useEffect, useState } from "react";
import { ClockIcon, LockIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cancelQr, onQrScreen, type QrScreen } from "@/lib/mobile";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";

const SECOND_MS = 1000;
/** The countdown turns amber from here on. */
const LOW_SECONDS = 10;
/** The seconds a screen reader is told about; the visible countdown is not read out. */
const SPOKEN_SECONDS = [60, 30, 10];

/**
 * The QR screen a phone asked for (mobile FR-11..FR-14): over the whole window, focus on
 * «انصراف», Esc cancels. Rust opens and closes it; it never locks anything.
 */
export function PhoneQrScreen() {
  const { t } = useTranslation();
  const [screen, setScreen] = useState<(QrScreen & { until: number }) | null>(null);
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onQrScreen((next) => {
      setNow(Date.now());
      setScreen(next && { ...next, until: Date.now() + next.seconds * SECOND_MS });
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!screen) return;
    const timer = setInterval(() => setNow(Date.now()), SECOND_MS);
    return () => clearInterval(timer);
  }, [screen]);

  if (!screen) return null;
  const seconds = Math.ceil((screen.until - now) / SECOND_MS);
  // The code is dead by now, even if Rust's word for it has not come yet.
  if (seconds <= 0) return null;
  const low = seconds <= LOW_SECONDS;
  const spoken = SPOKEN_SECONDS.find((mark) => seconds === mark);

  return (
    <Dialog open onOpenChange={(open) => !open && void cancelQr()}>
      <DialogContent
        showCloseButton={false}
        className="inset-0 top-0 start-0 flex h-full w-full max-w-none translate-x-0 translate-y-0 flex-col items-center justify-center gap-3 overflow-y-auto rounded-none p-6 text-center ring-0 sm:max-w-none rtl:translate-x-0"
      >
        <p className="flex items-center gap-2 rounded-full bg-muted py-1 ps-1.5 pe-3.5 font-semibold">
          <span className="grid size-8 place-items-center rounded-full bg-primary text-primary-foreground" aria-hidden>
            {[...screen.fullName][0]}
          </span>
          {screen.fullName}
        </p>
        <DialogTitle className="text-xl">{t("mobile.qrScreen.title")}</DialogTitle>
        <DialogDescription className="max-w-[34em]">{t("mobile.qrScreen.lead")}</DialogDescription>
        {/* Always dark on white with its quiet zone, in both themes. */}
        <img
          src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(screen.svg)}`}
          alt={t("mobile.qrScreen.image")}
          className="size-[clamp(196px,33vh,320px)] rounded-md bg-white"
        />
        <p className={cn("flex items-center gap-1 tabular-nums", low ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground")} aria-hidden>
          <ClockIcon className="size-4" />
          {t("mobile.qrScreen.seconds", { seconds })}
        </p>
        <span className="h-1 w-40 shrink-0 overflow-hidden rounded-full bg-muted" aria-hidden>
          <span
            className={cn("block h-full rounded-full", low ? "bg-amber-600" : "bg-primary")}
            style={{ width: `${Math.min(100, (seconds / screen.seconds) * 100)}%` }}
          />
        </span>
        <span className="sr-only" aria-live="polite">
          {spoken ? t("mobile.qrScreen.left", { seconds: spoken }) : ""}
        </span>
        <span className="flex items-center gap-2">
          <Button autoFocus variant="outline" onClick={() => void cancelQr()}>
            {t("mobile.qrScreen.cancel")}
          </Button>
          <kbd className="text-xs text-muted-foreground" aria-hidden>
            Esc
          </kbd>
        </span>
        <p className="flex max-w-[34em] items-start gap-1.5 text-xs text-muted-foreground">
          <LockIcon className="mt-0.5 size-3.5 shrink-0" aria-hidden />
          {t("mobile.qrScreen.note")}
        </p>
      </DialogContent>
    </Dialog>
  );
}
