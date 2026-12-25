import { useEffect, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { CircleCheckIcon, FileIcon, TriangleAlertIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { fileSize } from "@/lib/file-size";
import { endPhoneFile, onPhoneFile, savePhoneFile, type FileDirection, type PhoneFile } from "@/lib/mobile";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * The files between the phone and this computer, over every page: a dialog that asks where to save a file from
 * the phone, then how each file moves on, until closed. Nothing of a file is stored before the colleague chose.
 */
export function PhoneFiles() {
  const [files, setFiles] = useState<Partial<Record<FileDirection, PhoneFile>>>({});

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onPhoneFile((file) => setFiles((shown) => ({ ...shown, [file.direction]: file }))).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  const { fromPhone, toPhone } = files;
  const asked = fromPhone?.state === "asking" ? fromPhone : undefined;
  const cards = [asked ? undefined : fromPhone, toPhone].filter((file): file is PhoneFile => file !== undefined && file.state !== "closed");
  return (
    <>
      {asked && <AskWhereToSave key={asked.id} file={asked} />}
      {cards.length > 0 && (
        <div className="pointer-events-none fixed end-4 bottom-4 z-50 flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2">
          {cards.map((file) => (
            <FileCard
              key={file.direction}
              file={file}
              onClose={() => setFiles((shown) => ({ ...shown, [file.direction]: undefined }))}
            />
          ))}
        </div>
      )}
    </>
  );
}

/** A size in bytes as text, such as "2.4 MB". */
function useFormatSize(): (bytes: number) => string {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return (bytes) => {
    const { n, unit, decimals } = fileSize(bytes);
    return t(`mobile.files.${unit}`, { n: new Intl.NumberFormat(language.code, { maximumFractionDigits: decimals }).format(n) });
  };
}

function AskWhereToSave({ file }: { file: PhoneFile }) {
  const { t } = useTranslation();
  const formatSize = useFormatSize();
  const [error, setError] = useState<RustMessage | null>(null);
  const [choosing, setChoosing] = useState(false);

  async function choose() {
    setError(null);
    setChoosing(true);
    try {
      const path = await save({ title: t("mobile.files.save"), defaultPath: file.name });
      if (path) await savePhoneFile(file.id, path);
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setChoosing(false);
    }
  }

  return (
    <Dialog open>
      {/* Only an answer closes it: the phone waits for one. */}
      <DialogContent showCloseButton={false} className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("mobile.files.fromPhone")}</DialogTitle>
          <DialogDescription className="[overflow-wrap:anywhere]">
            <bdi>{file.name}</bdi> ({formatSize(file.size)})
          </DialogDescription>
        </DialogHeader>
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {translateMessage(error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" disabled={choosing} onClick={() => void endPhoneFile(file)}>
            {t("mobile.files.decline")}
          </Button>
          <Button disabled={choosing} onClick={() => void choose()}>
            {t("mobile.files.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** What happens to `file` now. */
function useStatus(file: PhoneFile): string {
  const { t } = useTranslation();
  const toPhone = file.direction === "toPhone";
  switch (file.state) {
    case "asking":
      return t("mobile.files.waitingOnPhone");
    case "saved":
      return t(toPhone ? "mobile.files.saved" : "mobile.files.sent");
    case "failed":
      return file.message ? translateMessage(file.message) : "";
    default:
      return t(toPhone ? "mobile.files.sending" : "mobile.files.receiving");
  }
}

function FileCard({ file, onClose }: { file: PhoneFile; onClose: () => void }) {
  const { t } = useTranslation();
  const formatSize = useFormatSize();
  const status = useStatus(file);
  const over = file.state === "saved" || file.state === "failed";
  return (
    <div className="pointer-events-auto flex gap-3 rounded-lg border bg-popover px-4 py-3 text-sm text-popover-foreground shadow-lg animate-in fade-in slide-in-from-bottom-2">
      <StateIcon state={file.state} />
      <div className="flex min-w-0 flex-1 flex-col gap-1.5">
        {/* Cut at its own end, but beside the icon whatever its direction. */}
        <bdi className="truncate font-medium [text-align:-webkit-match-parent]" title={file.name}>
          {file.name}
        </bdi>
        <p role="status">{status}</p>
        {file.state === "moving" && (
          <>
            <span className="h-1.5 overflow-hidden rounded-full bg-muted" aria-hidden>
              <span className="block h-full rounded-full bg-primary" style={{ width: `${(file.done / (file.size || 1)) * 100}%` }} />
            </span>
            <p className="text-xs text-muted-foreground tabular-nums">
              {t("mobile.files.progress", { done: formatSize(file.done), size: formatSize(file.size) })}
            </p>
          </>
        )}
        {!over && (
          <Button size="sm" variant="outline" className="self-start" onClick={() => void endPhoneFile(file)}>
            {t("mobile.files.cancel")}
          </Button>
        )}
      </div>
      {over && (
        <Button variant="ghost" size="icon-xs" aria-label={t("mobile.files.close")} onClick={onClose}>
          <XIcon />
        </Button>
      )}
    </div>
  );
}

function StateIcon({ state }: { state: PhoneFile["state"] }) {
  if (state === "saved") return <CircleCheckIcon className="mt-0.5 size-4 shrink-0 text-emerald-600 dark:text-emerald-400" />;
  if (state === "failed") return <TriangleAlertIcon className="mt-0.5 size-4 shrink-0 text-destructive" />;
  return <FileIcon className="mt-0.5 size-4 shrink-0 text-primary" />;
}
