import { useState, type ReactNode } from "react";
import { FileAudioIcon, InfoIcon, LoaderCircleIcon, MicIcon, SquareIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import { clock, MAX_RECORDING_MS, type VoiceClip } from "@/lib/assistant-voice";
import { asksForDownload, putOffDownload, SPEECH_LANGUAGE, useSpeechModel } from "@/lib/speech-model";
import type { VoiceClipControl } from "@/lib/use-voice-clip";
import { SpeechModelDialog } from "@/components/speech-model-dialog";
import { Button } from "@/components/ui/button";

/**
 * Records a voice message, beside the send button. What turns speech into text on this computer is
 * downloaded on its own: without it, or once for each new version, a click offers the download instead.
 */
export function RecordButton({ voice, disabled }: { voice: VoiceClipControl; disabled: boolean }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const speechModel = useSpeechModel();
  const [asking, setAsking] = useState(false);

  function record() {
    if (language.code === SPEECH_LANGUAGE && asksForDownload(speechModel)) setAsking(true);
    else void voice.record();
  }

  function stopAsking() {
    setAsking(false);
    if (speechModel.offer) putOffDownload(speechModel.offer.version);
  }

  return (
    <>
      <Button
        size="icon"
        variant="ghost"
        aria-label={t("assistant.voice.record")}
        title={t("assistant.voice.record")}
        data-guide={t("guide.assistant.voice")}
        disabled={disabled}
        onClick={record}
      >
        <MicIcon />
      </Button>
      <SpeechModelDialog open={asking} onClose={stopAsking} />
    </>
  );
}

interface VoicePanelProps {
  voice: VoiceClipControl;
  /** The recording is being turned into text. */
  hearing: boolean;
  disabled: boolean;
  /** A spoken recording's words are sent at once; else they go into the message box. */
  sends: boolean;
  onTranscribe: (clip: VoiceClip) => void;
  /** The stop button, while it runs. */
  stop: ReactNode;
}

/** In place of the message box while there is a recording or a picked file. */
export function VoicePanel({ voice, hearing, disabled, sends, onTranscribe, stop }: VoicePanelProps) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { state } = voice;
  if (state.kind === "none") return null;
  const recording = state.kind !== "ready";
  const ms = state.kind === "recording" ? state.ms : 0;
  const sent = sends && state.kind === "ready" && state.clip.source === "recorded";
  return (
    <div className="flex flex-col gap-2">
      <div
        role="group"
        aria-label={t("assistant.voice.record")}
        className={`flex flex-wrap items-center gap-2 rounded-lg border p-2 text-sm ${recording ? "border-destructive/60 bg-destructive/5" : ""}`}
      >
        <Button
          size="icon"
          variant="ghost"
          aria-label={t("assistant.voice.discard")}
          title={t("assistant.voice.discard")}
          disabled={hearing}
          onClick={voice.discard}
        >
          <Trash2Icon />
        </Button>
        {state.kind === "ready" ? (
          <>
            {state.clip.name !== null && (
              <span className="flex min-w-0 items-center gap-1.5">
                <FileAudioIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                <span className="truncate" dir="auto">
                  {state.clip.name}
                </span>
              </span>
            )}
            <audio
              src={state.url}
              controls
              controlsList="nodownload noplaybackrate"
              aria-label={t("assistant.voice.listen")}
              className="h-9 min-w-40 flex-1"
            />
            {hearing ? (
              <>
                <span className="flex items-center gap-2" role="status">
                  <LoaderCircleIcon className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
                  {t("assistant.voice.transcribing")}
                </span>
                {stop}
              </>
            ) : (
              <Button autoFocus disabled={disabled} onClick={() => onTranscribe(state.clip)}>
                {t(sent ? "assistant.send" : "assistant.voice.transcribe")}
              </Button>
            )}
          </>
        ) : (
          <>
            <span className="size-2.5 shrink-0 animate-pulse rounded-full bg-destructive motion-reduce:animate-none" aria-hidden />
            <span className="flex flex-col leading-5">
              <span className="font-semibold" role="status">
                {t(state.kind === "starting" ? "assistant.voice.starting" : "assistant.voice.recording")}
              </span>
              <span className="text-xs text-muted-foreground tabular-nums">
                {t("assistant.voice.time", { time: clock(ms, language.code), limit: clock(MAX_RECORDING_MS, language.code) })}
              </span>
            </span>
            <span className="h-1.5 min-w-10 flex-1 overflow-hidden rounded-full bg-muted" aria-hidden>
              <span className="block h-full bg-destructive" style={{ width: `${Math.min(100, (100 * ms) / MAX_RECORDING_MS)}%` }} />
            </span>
            <Button key={state.kind} autoFocus variant="outline" disabled={state.kind === "starting"} onClick={voice.finish}>
              <SquareIcon />
              {t("assistant.voice.finish")}
            </Button>
          </>
        )}
      </div>
      <p className="flex items-start gap-1.5 text-xs leading-5 text-muted-foreground">
        <InfoIcon className="mt-1 size-3 shrink-0" aria-hidden />
        {t(recording ? "assistant.voice.recordingHint" : sent ? "assistant.voice.sendHint" : "assistant.voice.readyHint")}
      </p>
    </div>
  );
}
