import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type Ref, type RefObject } from "react";
import {
  CheckIcon,
  CircleCheckIcon,
  CloudOffIcon,
  InfoIcon,
  LoaderCircleIcon,
  MicIcon,
  PowerOffIcon,
  TriangleAlertIcon,
  XIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import {
  DISCLOSURE_OUTDATED,
  disclosureBlocks,
  voiceSwitch,
  type AccessLine,
  type AccessView,
  type Disclosure,
} from "@/lib/assistant-access";
import type { AssistantAccessControl } from "@/lib/use-assistant-access";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";

/** The parts of the owner's switch on the assistant page (src/lib/assistant-access.ts decides what is shown). */

export const ACCESS_LINE_ID = "assistant-access-line";

interface AccessBarProps {
  bar: NonNullable<AccessView["bar"]>;
  /** The switch for voice, which is beside the text. */
  voice: "on" | "off" | null;
  onRead: () => void;
  /** Opens the text at the switch for voice. */
  onVoice: () => void;
  onTurnOff: () => void;
}

/** The state and its buttons: in the title row from 1280 px, below that on a row of its own under the tabs. */
export function AccessBar({ bar, voice, onRead, onVoice, onTurnOff }: AccessBarProps) {
  const { t } = useTranslation();
  const on = bar === "on" || bar === "turningOff";
  return (
    <div className="order-3 flex min-h-7 basis-full flex-wrap items-center gap-x-3 gap-y-1 text-sm xl:order-none xl:basis-auto">
      {bar === "reading" && <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground motion-reduce:animate-none" aria-hidden />}
      {on && (
        <span className="flex items-center gap-1.5 font-medium">
          <CircleCheckIcon className="size-4 shrink-0 text-emerald-700 dark:text-emerald-400" aria-hidden />
          {t("assistant.access.on")}
        </span>
      )}
      {bar === "off" && (
        <span className="flex items-center gap-1.5 font-medium">
          <PowerOffIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
          {t("assistant.access.off")}
        </span>
      )}
      <span className="ms-auto flex gap-2 xl:ms-0">
        {on && voice && (
          <Button size="sm" variant={voice === "on" ? "ghost" : "outline"} onClick={onVoice}>
            <MicIcon aria-hidden />
            {t(voice === "on" ? "assistant.voice.access.on" : "assistant.voice.access.turnOn")}
          </Button>
        )}
        {on && (
          <Button size="sm" variant="ghost" onClick={onRead}>
            {t("assistant.access.read")}
          </Button>
        )}
        {(on || bar === "turnOff") && (
          <Button size="sm" variant="outline" disabled={bar === "turningOff"} onClick={onTurnOff}>
            {bar === "turningOff" && <LoaderCircleIcon className="animate-spin motion-reduce:animate-none" aria-hidden />}
            {t("assistant.access.turnOff")}
          </Button>
        )}
        {bar === "off" && (
          <Button size="sm" variant="outline" onClick={onRead}>
            {t("assistant.access.readAndTurnOn")}
          </Button>
        )}
      </span>
    </div>
  );
}

const LINE_COLORS: Record<AccessLine["icon"], string> = {
  success: "[&>svg]:text-emerald-700 dark:[&>svg]:text-emerald-400",
  done: "[&>svg]:text-muted-foreground",
  info: "[&>svg]:text-muted-foreground",
  offline: "[&>svg]:text-muted-foreground",
  warning: "text-amber-700 dark:text-amber-400",
};

const LINE_ICONS: Record<AccessLine["icon"], LucideIcon> = {
  success: CheckIcon,
  done: CheckIcon,
  info: InfoIcon,
  offline: CloudOffIcon,
  warning: TriangleAlertIcon,
};

/** What there is to say about the state, under the title. It takes the focus after a switch. */
export function AccessLineText({ line, ref }: { line: AccessLine; ref: Ref<HTMLParagraphElement> }) {
  const Icon = LINE_ICONS[line.icon];
  return (
    <p
      ref={ref}
      id={ACCESS_LINE_ID}
      role="status"
      tabIndex={-1}
      className={cn("flex items-start gap-2 text-sm leading-6 outline-none", LINE_COLORS[line.icon])}
    >
      <Icon className="mt-1 size-4 shrink-0" aria-hidden />
      <span>{translateMessage({ key: line.key })}</span>
    </p>
  );
}

interface OffBandProps {
  foot: "off" | "askOwner";
  onRead: () => void;
  /** The stop button, while a request from before still runs. */
  stop: ReactNode;
}

/** In place of the message box while the assistant is off: the owner can turn it on, a colleague is told who can. */
export function OffBand({ foot, onRead, stop }: OffBandProps) {
  const { t } = useTranslation();
  const isOwner = foot === "off";
  return (
    <div className="flex items-start gap-2 rounded-lg border bg-muted/60 p-3 text-sm leading-6">
      <PowerOffIcon className="mt-1 size-4 shrink-0 text-primary" aria-hidden />
      <div className="flex flex-col gap-2">
        {isOwner ? (
          <p>
            <span className="block font-semibold">{t("assistant.access.off")}</span>
            {t("assistant.access.offHint")}
          </p>
        ) : (
          <p role="status">{t("assistant.access.askOwner")}</p>
        )}
        {(isOwner || stop) && (
          <div className="flex flex-wrap gap-2">
            {isOwner && <Button onClick={onRead}>{t("assistant.access.readAndTurnOn")}</Button>}
            {stop}
          </div>
        )}
      </div>
    </div>
  );
}

interface DisclosureDialogProps {
  open: boolean;
  /** Opens at the switch for voice, below the text. */
  atVoice: boolean;
  access: AssistantAccessControl;
  /** With `turnedOn`, the server confirmed it while the text was open. Stable: a new one loads the text again. */
  onClose: (turnedOn: boolean) => void;
  /** Puts the focus where it belongs once the dialog is gone. */
  onRestoreFocus: () => void;
}

/** The text the owner reads before turning the assistant on, or again while it is on. */
export function DisclosureDialog({ open, atVoice, access, onClose, onRestoreFocus }: DisclosureDialogProps) {
  const { t } = useTranslation();
  const [accepting, setAccepting] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  return (
    // While the acceptance is sent, closing waits for the server's answer.
    <Dialog open={open} onOpenChange={(next) => !next && !accepting && onClose(false)}>
      <DialogContent
        showCloseButton={false}
        aria-describedby={undefined}
        className="flex max-h-[calc(100svh-2rem)] flex-col gap-0 p-0 sm:max-w-xl"
        onOpenAutoFocus={(event) => {
          // The text, never the button that accepts it (AC-135).
          event.preventDefault();
          bodyRef.current?.focus();
        }}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          onRestoreFocus();
        }}
      >
        <div className="flex shrink-0 items-center justify-between border-b py-2 ps-4 pe-2">
          <DialogTitle className="leading-7">{t("assistant.title")}</DialogTitle>
          <Button variant="ghost" size="icon-sm" aria-label={t("assistant.access.close")} disabled={accepting} onClick={() => onClose(false)}>
            <XIcon />
          </Button>
        </div>
        <div
          ref={bodyRef}
          tabIndex={0}
          role="region"
          aria-label={t("assistant.title")}
          className="flex min-h-0 flex-col gap-4 overflow-y-auto rounded-b-xl px-6 pt-4 pb-5 outline-none *:shrink-0 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
        >
          <DisclosureReader access={access} atVoice={atVoice} accepting={accepting} onAccepting={setAccepting} onClose={onClose} bodyRef={bodyRef} />
        </div>
      </DialogContent>
    </Dialog>
  );
}

type Content =
  | { kind: "loading" }
  | { kind: "failed"; error: RustMessage }
  /** `changed`: this text replaced the one the owner had accepted or was accepting. */
  | { kind: "text"; clinicEnabled: boolean; disclosure: Disclosure; changed: boolean };

interface DisclosureReaderProps extends Pick<DisclosureDialogProps, "atVoice" | "access" | "onClose"> {
  accepting: boolean;
  onAccepting: (accepting: boolean) => void;
  bodyRef: RefObject<HTMLDivElement | null>;
}

/** Loads the text from the server each time it is opened, together with the state (AC-134). */
function DisclosureReader({ atVoice, access: { state, load, accept, setVoice }, accepting, onAccepting, onClose, bodyRef }: DisclosureReaderProps) {
  const { t } = useTranslation();
  const [content, setContent] = useState<Content>({ kind: "loading" });
  const [error, setError] = useState<RustMessage | null>(null);
  /** Loads the text again for each new value; `refused`: the version he accepted is no longer the current one. */
  const [reading, setReading] = useState({ refused: false });
  const [wasOn] = useState(state.access?.clinicEnabled ?? false);

  useEffect(() => {
    let gone = false;
    setContent({ kind: "loading" });
    load().then(
      ({ clinicEnabled, disclosure, reason }) => {
        if (gone) return;
        const changed = reading.refused || (wasOn && reason === DISCLOSURE_OUTDATED);
        if (disclosure) setContent({ kind: "text", clinicEnabled, disclosure, changed });
        else if (clinicEnabled) setContent({ kind: "failed", error: { key: "auth.errors.serverUnreachable" } });
        // It cannot be turned on now; the page says so.
        else onClose(false);
      },
      (e) => {
        if (!gone) setContent({ kind: "failed", error: toRustMessage(e) });
      },
    );
    return () => {
      gone = true;
    };
  }, [load, onClose, reading, wasOn]);

  // The acceptance was confirmed, now or by a later read after it got no answer.
  const turnedOn =
    content.kind === "text" && !content.clinicEnabled && !accepting && state.status === "known" && state.access?.clinicEnabled === true;
  useEffect(() => {
    if (turnedOn) onClose(true);
  }, [turnedOn, onClose]);

  useLayoutEffect(() => {
    if (error && bodyRef.current) bodyRef.current.scrollTop = bodyRef.current.scrollHeight;
  }, [error, bodyRef]);

  // Only the owner gets a text to read here.
  const voice = voiceSwitch(state, true);

  // Once, when the text is there: the switch comes into sight, but its button never gets the focus (AC-135).
  const voiceRef = useRef<HTMLDivElement>(null);
  const showVoice = useRef(atVoice);
  useLayoutEffect(() => {
    if (!showVoice.current || !voiceRef.current) return;
    showVoice.current = false;
    voiceRef.current.scrollIntoView({ block: "end" });
    voiceRef.current.focus({ preventScroll: true });
  }, [content, voice]);

  async function send(work: () => Promise<void>) {
    onAccepting(true);
    setError(null);
    // The buttons wait, so the text takes the focus: no second Enter accepts a text not read (N-1).
    bodyRef.current?.focus({ preventScroll: true });
    try {
      await work();
    } catch (e) {
      const message = toRustMessage(e);
      if (message.key === DISCLOSURE_OUTDATED) setReading({ refused: true });
      else setError(message);
    } finally {
      onAccepting(false);
    }
  }

  const close = (
    <Button variant="outline" disabled={accepting} onClick={() => onClose(false)}>
      {content.kind === "text" && !content.clinicEnabled ? t("assistant.access.cancel") : t("assistant.access.close")}
    </Button>
  );
  switch (content.kind) {
    case "loading":
      return (
        <div className="grid min-h-40 place-items-center" role="status">
          <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground motion-reduce:animate-none" aria-hidden />
        </div>
      );
    case "failed":
      return (
        <>
          <Notice variant="destructive" text={translateMessage(content.error)} />
          <div>{close}</div>
        </>
      );
    case "text":
      return (
        <>
          {content.changed && <Notice variant="warning" text={t("assistant.reasons.ai_disclosure_outdated")} />}
          <DisclosureText disclosure={content.disclosure} />
          <div className="flex flex-col gap-3 border-t pt-4">
            {error && <Notice variant="destructive" text={translateMessage(error)} />}
            {content.clinicEnabled && voice && (
              <div
                ref={voiceRef}
                tabIndex={-1}
                className="flex flex-wrap items-center gap-2 rounded-lg border p-3 text-sm leading-6 outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <MicIcon className="size-4 shrink-0 text-primary" aria-hidden />
                <p className="min-w-40 flex-1" role="status">
                  <span className="block font-semibold">{t(voice === "on" ? "assistant.voice.access.on" : "assistant.voice.access.off")}</span>
                  {t("assistant.voice.access.hint")}
                </p>
                <Button
                  variant="outline"
                  disabled={accepting}
                  onClick={() => void send(() => setVoice(voice === "off", content.disclosure))}
                >
                  {accepting && <LoaderCircleIcon className="animate-spin motion-reduce:animate-none" aria-hidden />}
                  {t(voice === "on" ? "assistant.voice.access.turnOff" : "assistant.voice.access.turnOn")}
                </Button>
              </div>
            )}
            <div className="flex flex-wrap gap-2">
              {!content.clinicEnabled && (
                <Button disabled={accepting} onClick={() => void send(() => accept(content.disclosure))}>
                  {accepting && <LoaderCircleIcon className="animate-spin motion-reduce:animate-none" aria-hidden />}
                  {t("assistant.access.accept")}
                </Button>
              )}
              {close}
            </div>
          </div>
        </>
      );
  }
}

function Notice({ variant, text }: { variant: "destructive" | "warning"; text: string }) {
  return (
    <Alert variant={variant}>
      <TriangleAlertIcon aria-hidden />
      <AlertDescription>{text}</AlertDescription>
    </Alert>
  );
}

/** Word for word and with its line breaks, as text nodes; only a part's place gives it weight. */
function DisclosureText({ disclosure }: { disclosure: Disclosure }) {
  return (
    // The direction is the text's own: its language can differ from the app's.
    <div lang={disclosure.language} dir="auto" className="flex flex-col gap-3.5 text-sm leading-[26px]">
      {disclosureBlocks(disclosure.text).map((block, index) => (
        <p key={index} className={cn("whitespace-pre-wrap", block.title && "text-base leading-7 font-semibold")}>
          {block.heading && <span className="font-semibold">{block.heading}</span>}
          {block.body}
        </p>
      ))}
    </div>
  );
}
