import { useRef } from "react";
import { LoaderCircleIcon, PaperclipIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import { PHOTO_TYPES, type Photo } from "@/lib/assistant-photo";
import { AUDIO_FILES } from "@/lib/assistant-voice";
import type { PhotosControl } from "@/lib/use-photos";
import { Button } from "@/components/ui/button";

interface AttachButtonProps {
  /** What may be sent now. */
  photos: boolean;
  audio: boolean;
  disabled: boolean;
  onFiles: (files: File[]) => void;
}

/** The paperclip: photos, or an audio file, whichever may be sent. */
export function AttachButton({ photos, audio, disabled, onFiles }: AttachButtonProps) {
  const { t } = useTranslation();
  const fileRef = useRef<HTMLInputElement>(null);
  const label = t(photos && audio ? "assistant.photo.attach" : photos ? "assistant.photo.pick" : "assistant.voice.pick");
  return (
    <>
      <Button
        size="icon"
        variant="ghost"
        aria-label={label}
        title={label}
        disabled={disabled}
        onClick={() => fileRef.current?.click()}
        data-guide={t("guide.assistant.attach")}
      >
        <PaperclipIcon />
      </Button>
      <input
        ref={fileRef}
        type="file"
        multiple={photos}
        accept={[...(photos ? PHOTO_TYPES : []), ...(audio ? [AUDIO_FILES] : [])].join(",")}
        className="hidden"
        onChange={({ currentTarget: input }) => {
          const files = [...(input.files ?? [])];
          // So that the same file can be picked again.
          input.value = "";
          if (files.length > 0) onFiles(files);
        }}
      />
    </>
  );
}

/** The photos of a sent message, small, inside it. */
export function SentPhotos({ photos }: { photos: Photo[] }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return (
    <ul className="flex flex-wrap gap-1.5">
      {photos.map((photo, index) => (
        <li key={photo.id} className="size-24 overflow-hidden rounded-lg border">
          <img
            src={photo.url}
            alt={t("assistant.photo.item", { number: new Intl.NumberFormat(language.code).format(index + 1) })}
            className="size-full object-cover"
            draggable={false}
          />
        </li>
      ))}
    </ul>
  );
}

/** The photos of the next message, above the message box. */
export function PhotoStrip({ control, disabled, onRemoved }: { control: PhotosControl; disabled: boolean; onRemoved: () => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  if (control.photos.length === 0 && !control.busy) return null;
  return (
    <ul className="flex flex-wrap items-center gap-1.5">
      {control.photos.map((photo, index) => {
        const number = new Intl.NumberFormat(language.code).format(index + 1);
        return (
          <li key={photo.id} className="relative size-16 overflow-hidden rounded-lg border">
            <img src={photo.url} alt={t("assistant.photo.item", { number })} className="size-full object-cover" draggable={false} />
            <button
              type="button"
              className="absolute end-0.5 top-0.5 grid size-6 place-items-center rounded-full bg-black/60 text-white outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
              aria-label={t("assistant.photo.remove", { number })}
              title={t("assistant.photo.remove", { number })}
              disabled={disabled}
              onClick={() => {
                control.remove(photo.id);
                onRemoved();
              }}
            >
              <XIcon className="size-3.5" aria-hidden />
            </button>
          </li>
        );
      })}
      {control.busy && (
        <li role="status">
          <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground motion-reduce:animate-none" aria-hidden />
          <span className="sr-only">{t("assistant.photo.preparing")}</span>
        </li>
      )}
    </ul>
  );
}
