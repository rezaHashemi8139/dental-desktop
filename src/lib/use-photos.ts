import { useCallback, useRef, useState } from "react";
import type { RustMessage } from "@/i18n/message";
import { fittedSize, MAX_FILE_BYTES, MAX_PHOTO_BYTES, type Photo } from "@/lib/assistant-photo";

const FORMAT = "assistant.photo.errors.format";
const TOO_LARGE = "assistant.photo.errors.tooLarge";
const JPEG_QUALITY = [0.85, 0.6];

/** Draws the photo again, upright and small, as a JPEG with nothing but the picture. */
async function redraw(file: File): Promise<string> {
  if (file.size > MAX_FILE_BYTES) throw { key: TOO_LARGE } satisfies RustMessage;
  // Turned as the camera says, which the new file no longer does.
  const picture = await createImageBitmap(file).catch(() => null);
  if (!picture) throw { key: FORMAT } satisfies RustMessage;
  try {
    const canvas = document.createElement("canvas");
    Object.assign(canvas, fittedSize(picture.width, picture.height));
    const pen = canvas.getContext("2d");
    if (!pen) throw { key: FORMAT } satisfies RustMessage;
    // JPEG has no transparency: without this it becomes black.
    pen.fillStyle = "white";
    pen.fillRect(0, 0, canvas.width, canvas.height);
    pen.imageSmoothingQuality = "high";
    pen.drawImage(picture, 0, 0, canvas.width, canvas.height);
    for (const quality of JPEG_QUALITY) {
      const url = canvas.toDataURL("image/jpeg", quality);
      // 4 characters stand for 3 bytes.
      if (url.length * 0.75 <= MAX_PHOTO_BYTES) return url;
    }
    throw { key: TOO_LARGE } satisfies RustMessage;
  } finally {
    picture.close();
  }
}

export interface PhotosControl {
  photos: Photo[];
  /** A photo is still being made smaller: a message sent now would go without it. */
  busy: boolean;
  add: (files: File[]) => Promise<void>;
  remove: (id: number) => void;
  /** Drops all of them, also those still being made smaller. */
  clear: () => void;
}

/** The photos of the next message, at most `max`, in memory only; they are gone with the page. */
export function usePhotos(max: number, onTooMany: () => void, onError: (error: RustMessage) => void): PhotosControl {
  const [photos, setPhotos] = useState<Photo[]>([]);
  const [working, setWorking] = useState(0);
  const nextId = useRef(1);
  /** Changes with `clear`, so that a photo added before it does not come back. */
  const round = useRef(0);
  const used = photos.length + working;

  async function add(files: File[]) {
    const taken = files.slice(0, Math.max(0, max - used));
    if (taken.length < files.length) onTooMany();
    const mine = round.current;
    setWorking((count) => count + taken.length);
    for (const file of taken) {
      try {
        const url = await redraw(file);
        if (mine !== round.current) return;
        const id = nextId.current++;
        setPhotos((list) => [...list, { id, url }]);
      } catch (e) {
        if (mine !== round.current) return;
        onError(e as RustMessage);
      }
      setWorking((count) => count - 1);
    }
  }

  const remove = useCallback((id: number) => setPhotos((list) => list.filter((photo) => photo.id !== id)), []);
  const clear = useCallback(() => {
    round.current += 1;
    setWorking(0);
    setPhotos([]);
  }, []);
  return { photos, busy: working > 0, add, remove, clear };
}
