import { useCallback, useEffect, useRef, useState } from "react";
import type { RustMessage } from "@/i18n/message";
import { MAX_AUDIO_BYTES, microphoneError, RECORDING_TYPE, recordingFull, TOO_LARGE, type VoiceClip } from "@/lib/assistant-voice";

/** Speech needs no more: two minutes are about half a megabyte. */
const BITS_PER_SECOND = 32_000;
/** How often the recorder hands over what it has, and the shown time moves. */
const SLICE_MS = 1000;

export type VoiceState =
  | { kind: "none" }
  /** The microphone was asked for and has not answered. */
  | { kind: "starting" }
  | { kind: "recording"; ms: number }
  /** `url`: for listening to it before it is sent. */
  | { kind: "ready"; clip: VoiceClip; url: string };

export interface VoiceClipControl {
  state: VoiceState;
  record: () => Promise<void>;
  /** Ends the recording and keeps it. */
  finish: () => void;
  pick: (file: File) => void;
  /** Drops the recording or the file for good. */
  discard: () => void;
}

/** One recording or picked file at a time, in memory only; it is gone with the page. */
export function useVoiceClip(onError: (error: RustMessage) => void): VoiceClipControl {
  const [state, setState] = useState<VoiceState>({ kind: "none" });
  /** Ends whatever goes on now, without keeping it; a later start has its own. */
  const drop = useRef<() => void>(() => {});
  const finishRef = useRef<() => void>(() => {});

  const discard = useCallback(() => {
    drop.current();
    drop.current = () => {};
    finishRef.current = () => {};
    setState({ kind: "none" });
  }, []);
  // Also when the computer is locked: the page goes away then.
  useEffect(() => () => drop.current(), []);

  const keep = useCallback((clip: VoiceClip) => {
    const url = URL.createObjectURL(clip.data);
    drop.current = () => URL.revokeObjectURL(url);
    setState({ kind: "ready", clip, url });
  }, []);

  const pick = useCallback(
    (file: File) => {
      if (file.size > MAX_AUDIO_BYTES) onError({ key: TOO_LARGE });
      else keep({ source: "file", data: file, name: file.name });
    },
    [keep, onError],
  );

  const record = useCallback(async () => {
    let dropped = false;
    let end = () => {};
    drop.current = () => {
      dropped = true;
      end();
    };
    setState({ kind: "starting" });
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true } });
      const release = () => stream.getTracks().forEach((track) => track.stop());
      if (dropped) return release();
      end = release;
      const recorder = new MediaRecorder(stream, { mimeType: RECORDING_TYPE, audioBitsPerSecond: BITS_PER_SECOND });
      const parts: Blob[] = [];
      let bytes = 0;
      const startedAt = performance.now();
      const stop = () => {
        if (recorder.state !== "inactive") recorder.stop();
        release();
      };
      end = stop;
      finishRef.current = stop;
      recorder.ondataavailable = ({ data }) => {
        if (dropped) return;
        parts.push(data);
        bytes += data.size;
        const ms = performance.now() - startedAt;
        if (recorder.state !== "recording") return;
        setState({ kind: "recording", ms });
        if (recordingFull(ms, bytes, data.size)) stop();
      };
      // Also when the microphone is unplugged: what was said until then is kept.
      recorder.onstop = () => {
        release();
        if (!dropped) keep({ source: "recorded", data: new Blob(parts, { type: RECORDING_TYPE }), name: null });
      };
      recorder.start(SLICE_MS);
      setState({ kind: "recording", ms: 0 });
    } catch (e) {
      end();
      if (dropped) return;
      discard();
      onError({ key: microphoneError(e) });
    }
  }, [discard, keep, onError]);

  const finish = useCallback(() => finishRef.current(), []);
  return { state, record, finish, pick, discard };
}
