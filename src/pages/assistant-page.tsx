import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { Link } from "@tanstack/react-router";
import {
  CheckIcon,
  CloudOffIcon,
  ImageIcon,
  LoaderCircleIcon,
  PlusIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  SmartphoneIcon,
  SparklesIcon,
  SquareIcon,
  Trash2Icon,
  TriangleAlertIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { can, useSession } from "@/auth/store";
import { useCalendar, useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  conversationMessages,
  decide,
  deleteConversation,
  discardTranscript,
  listActions,
  listConversations,
  newConversation,
  onAssistantEvents,
  recheckCard,
  retryTurn,
  sendMessage,
  stopTurn,
  transcribe,
  undoBooking,
  type ConversationItem,
  type LoggedAction,
} from "@/lib/assistant";
import { accessView, voiceSwitch, type AccessView } from "@/lib/assistant-access";
import {
  applyEvent,
  EMPTY_CHAT,
  fromStored,
  retryOffered,
  spendUndo,
  workingKey,
  type AssistantCard,
  type ChatItem,
  type ChatState,
  type ClashView,
  type PatientView,
  type SlotView,
} from "@/lib/assistant-chat";
import { photoData, sortFiles } from "@/lib/assistant-photo";
import { MAX_MESSAGE_CHARS, STOPPED, withTranscript, type VoiceClip } from "@/lib/assistant-voice";
import { attachedConversation, onPhoneConversation } from "@/lib/mobile";
import type { Patient } from "@/lib/patients";
import { useAssistantAccess } from "@/lib/use-assistant-access";
import { usePhotos } from "@/lib/use-photos";
import { useVoiceClip } from "@/lib/use-voice-clip";
import { cn } from "@/lib/utils";
import { ACCESS_LINE_ID, AccessBar, AccessLineText, DisclosureDialog, OffBand } from "@/components/assistant-access";
import { AttachButton, PhotoStrip } from "@/components/assistant-attachments";
import { RecordButton, VoicePanel } from "@/components/assistant-voice";
import { PatientDialog } from "@/components/patient-dialog";
import { AlertChip } from "@/components/patient-medical-card";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { Textarea } from "@/components/ui/textarea";

// Keys built at runtime from Rust's codes; i18next cannot type-check them.
type DynamicT = (key: string, options?: Record<string, unknown>) => string;

const TIME: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
const MINUTE_MS = 60_000;
/** How far (pixels) from the end of the messages still counts as being there. */
const AT_END_PX = 40;
/** The tool name of a phone connection event in the log (src-tauri assistant_history.rs `PHONE_EVENT`). */
const PHONE_EVENT = "phone";

/** Whether the server can be reached with this login (AC-61); an offline login reaches it once it reconnected. */
function useOffline(): boolean {
  const connectivity = useConnectivity().status.state;
  const session = useSession();
  return connectivity === "offline" || connectivity === "serverUnavailable" || !session?.online;
}

/** Focuses the first of `elements` that is there and can take the focus. */
function focusFirst(elements: (HTMLElement | null)[]) {
  elements.find((element) => element?.isConnected && !element.matches(":disabled"))?.focus();
}

/**
 * /assistant: «دندان هوشمند». The colleague's own conversations, one conversation, and the message
 * box. Everything shown comes from Rust events; a card's button sends back only its token, and
 * only a click (or keyboard activation of that button) confirms: Enter in the box never does (FR-39).
 * The clinic owner turns it on and off here (src/lib/assistant-access.ts).
 */
export function AssistantPage() {
  const { t } = useTranslation();
  const session = useSession();
  const [view, setView] = useState<"chat" | "log">("chat");
  const audit = can(session, "ai.audit");
  const { language } = useLanguage();
  const offline = useOffline();
  const access = useAssistantAccess(language.code, offline);
  const isOwner = session?.isOwner ?? false;
  const shown = accessView(access.state, { isOwner, offline, tab: view });

  const lineRef = useRef<HTMLParagraphElement>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const [textOpen, setTextOpen] = useState(false);
  /** The button that opened the text, and whether the assistant was turned on since. */
  const opened = useRef<{ by: HTMLElement | null; turnedOn: boolean }>({ by: null, turnedOn: false });
  function openText() {
    opened.current = { by: document.activeElement as HTMLElement | null, turnedOn: false };
    setTextOpen(true);
  }
  const closeText = useCallback((turnedOn: boolean) => {
    opened.current.turnedOn = turnedOn;
    setTextOpen(false);
  }, []);
  function restoreFocus() {
    const { by, turnedOn } = opened.current;
    focusFirst(turnedOn ? [boxRef.current, lineRef.current] : [by, lineRef.current, boxRef.current]);
  }

  // The button that was clicked goes away with the state, so the line that says the result takes the focus.
  const [turnOffs, setTurnOffs] = useState(0);
  useEffect(() => {
    if (turnOffs) lineRef.current?.focus();
  }, [turnOffs]);
  async function turnOff() {
    await access.turnOff();
    setTurnOffs((count) => count + 1);
  }

  return (
    // Both tabs fill the page and scroll inside themselves, so turning off stays in sight (AC-136).
    <div className="flex w-full max-w-5xl flex-col gap-3" data-page-align="fill">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <h1 className="flex items-center gap-2 text-lg font-semibold">
          <SparklesIcon className="size-5 text-primary" aria-hidden />
          {t("assistant.title")}
        </h1>
        {shown.bar && <AccessBar bar={shown.bar} voice={voiceSwitch(access.state, isOwner)} onRead={openText} onTurnOff={() => void turnOff()} />}
        {audit && (
          <div className="ms-auto flex gap-1">
            <Button size="sm" variant={view === "chat" ? "secondary" : "ghost"} onClick={() => setView("chat")}>
              {t("assistant.tabs.chat")}
            </Button>
            <Button size="sm" variant={view === "log" ? "secondary" : "ghost"} onClick={() => setView("log")}>
              {t("assistant.tabs.log")}
            </Button>
          </div>
        )}
      </div>
      {shown.line && <AccessLineText line={shown.line} ref={lineRef} />}
      {view === "chat" ? (
        <Chat
          access={shown}
          voiceUsable={access.state.access?.voice ?? false}
          maxPhotos={access.state.access?.maxPhotos ?? 0}
          offline={offline}
          onReadText={openText}
          boxRef={boxRef}
        />
      ) : (
        <ActionLog />
      )}
      <DisclosureDialog open={textOpen} access={access} onClose={closeText} onRestoreFocus={restoreFocus} />
    </div>
  );
}

interface ChatProps {
  access: AccessView;
  /** The clinic's owner switched voice on and it can be used now. */
  voiceUsable: boolean;
  /** How many photos a message may have now (`AssistantAccess`). */
  maxPhotos: number;
  offline: boolean;
  /** Opens the text the owner reads before turning the assistant on. */
  onReadText: () => void;
  boxRef: RefObject<HTMLTextAreaElement | null>;
}

function Chat({ access, voiceUsable, maxPhotos, offline, onReadText, boxRef }: ChatProps) {
  const { t } = useTranslation();
  const { calendar } = useCalendar();
  const { language } = useLanguage();
  const [conversations, setConversations] = useState<ConversationItem[] | null>(null);
  const [current, setCurrentState] = useState<string | null>(null);
  // Read by the event listener: set before a command runs, so no event of a new conversation is missed.
  const currentRef = useRef<string | null>(null);
  const setCurrent = useCallback((id: string | null) => {
    currentRef.current = id;
    setCurrentState(id);
  }, []);
  const [chat, setChat] = useState<ChatState>(EMPTY_CHAT);
  const [text, setText] = useState("");
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  // AC-61: offline, history stays readable and nothing can be sent or queued.
  const locked = access.locked || offline;
  // Read after a wait: nothing is sent once the owner clicked "turn off".
  const lockedRef = useRef(locked);
  useLayoutEffect(() => {
    lockedRef.current = locked;
  }, [locked]);

  // The conversation the connected phone has open: read-only here (mobile FR-29d).
  const [attached, setAttachedState] = useState<string | null>(null);
  const attachedRef = useRef<string | null>(null);
  const setAttached = useCallback((id: string | null) => {
    attachedRef.current = id;
    setAttachedState(id);
  }, []);
  const readOnly = current !== null && current === attached;

  // A recording or picked file, and whether it is being turned into text or its text is in the box.
  const voice = useVoiceClip(setError);
  const [hearing, setHearing] = useState(false);
  const [heard, setHeard] = useState(false);
  const { discard } = voice;
  const nothingToSend = readOnly || access.foot !== "chat";
  useEffect(() => {
    if (nothingToSend) discard();
  }, [nothingToSend, discard]);

  // The photos of the next message, and files held over the page.
  const tooManyPhotos = () =>
    setError({ key: "assistant.photo.errors.limit", params: { max: new Intl.NumberFormat(language.code).format(maxPhotos) } });
  const photos = usePhotos(maxPhotos, tooManyPhotos, setError);
  const [dragging, setDragging] = useState(false);
  const { clear: clearPhotos } = photos;
  const noPhotos = nothingToSend || maxPhotos === 0;
  useEffect(() => {
    if (noPhotos) clearPhotos();
  }, [noPhotos, clearPhotos]);
  // The words of a recording are there to be corrected: the cursor goes behind them.
  const correcting = heard && voice.state.kind === "none";
  useEffect(() => {
    const box = boxRef.current;
    if (!correcting || !box) return;
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
  }, [correcting, boxRef]);

  // The messages follow the newest one, unless the user scrolled up to read.
  const messagesRef = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  const followNewest = useCallback(() => {
    const box = messagesRef.current;
    if (box && atEnd.current) box.scrollTop = box.scrollHeight;
  }, []);
  useLayoutEffect(followNewest, [followNewest, chat, running]);
  // The box also gets smaller when the input grows or the window shrinks.
  useEffect(() => {
    if (!messagesRef.current) return;
    const observer = new ResizeObserver(followNewest);
    observer.observe(messagesRef.current);
    return () => observer.disconnect();
  }, [followNewest]);

  // How many pages of the list are read, and whether there are older conversations.
  const pages = useRef(1);
  const [older, setOlder] = useState(false);
  const reload = useCallback(() => {
    listConversations(pages.current).then(
      ({ items, older }) => {
        setConversations(items);
        setOlder(older);
      },
      (e) => setError(toRustMessage(e)),
    );
  }, []);
  // The next page is read once the end of the list comes into sight.
  const listEndRef = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (!listEndRef.current) return;
    const observer = new IntersectionObserver(([end]) => {
      if (!end.isIntersecting) return;
      pages.current += 1;
      reload();
    });
    observer.observe(listEndRef.current);
    return () => observer.disconnect();
  }, [conversations, reload]);
  useEffect(() => {
    reload();
    attachedConversation().then(setAttached, () => setAttached(null));
  }, [reload, setAttached]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    // The phone opened a conversation, ended a request in it or let go of it. When the phone takes or
    // leaves the open one, it is shown again from the history: the buttons shown so far are void
    // (mobile FR-28, FR-29d). In between, the events keep it up to date.
    onPhoneConversation(async (conversation) => {
      reload();
      const now = await attachedConversation().catch(() => null);
      const moved = now !== attachedRef.current;
      setAttached(now);
      if (!moved || conversation !== currentRef.current) return;
      try {
        const messages = await conversationMessages(conversation);
        if (conversation === currentRef.current) setChat(fromStored(messages));
      } catch (e) {
        setError(toRustMessage(e));
      }
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [reload, setAttached]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onAssistantEvents((conversation, event) => {
      if (conversation !== currentRef.current) return;
      // The box empties once Rust took the text, so an ended conversation keeps it (AC-83).
      if (event.kind === "sent") {
        setText("");
        setHeard(false);
        if (event.images) clearPhotos();
        atEnd.current = true;
      }
      setChat((state) => applyEvent(state, event));
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [clearPhotos]);

  /** Runs a turn command; the box stays locked until it waits for a click or ends. */
  const run = useCallback(
    async (work: () => Promise<void>) => {
      setRunning(true);
      setError(null);
      try {
        await work();
      } catch (e) {
        setError(toRustMessage(e));
      } finally {
        setRunning(false);
        reload();
      }
    },
    [reload],
  );

  async function open(id: string) {
    setError(null);
    try {
      setChat(fromStored(await conversationMessages(id)));
      atEnd.current = true;
      setCurrent(id);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  async function start(carried = "") {
    setError(null);
    try {
      const id = await newConversation();
      setChat(EMPTY_CHAT);
      setCurrent(id);
      // AC-83: unsent text moves to the new conversation; nothing is sent by itself.
      setText(carried);
      reload();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  /** The open conversation, or a new one; null if nothing may be sent (any more). */
  async function conversation(): Promise<string | null> {
    const id = current ?? (await newConversation().catch((e) => void setError(toRustMessage(e))));
    if (!id || lockedRef.current) return null;
    if (!current) {
      setCurrent(id);
      setChat(EMPTY_CHAT);
    }
    return id;
  }

  const message = text.trim();
  // Only the words of a recording can be longer than the box takes.
  const tooLong = message.length > MAX_MESSAGE_CHARS;
  const sendable = (message !== "" || photos.photos.length > 0) && !tooLong && !photos.busy && !running && !locked;

  async function send() {
    if (!sendable) return;
    const id = await conversation();
    if (id) await run(() => sendMessage(id, message, photos.photos.map(photoData), calendar, language.code));
  }

  const attachable = (maxPhotos > 0 || voiceUsable) && !nothingToSend && !chat.ended && !running && !locked && voice.state.kind === "none";

  /** Files that were picked, dropped or pasted. */
  function attach(files: File[]) {
    setError(null);
    const { photos: pictures, audio, refused } = sortFiles(files, { photos: maxPhotos > 0, audio: voiceUsable });
    if (pictures.length > 0) void photos.add(pictures);
    if (audio) voice.pick(audio);
    else boxRef.current?.focus();
    if (refused) {
      const accepted = maxPhotos === 0 ? "onlyAudio" : voiceUsable ? "photoOrAudio" : "onlyPhotos";
      setError({ key: `assistant.photo.errors.${accepted}`, params: { name: refused.name } });
    }
  }

  /** The words go into the box, to be corrected and sent by hand; the recording is kept if there are none. */
  async function hear(clip: VoiceClip) {
    if (running || locked) return;
    const id = await conversation();
    if (!id) return;
    setHearing(true);
    await run(async () => {
      try {
        const words = await transcribe(id, clip, calendar, language.code);
        setText((box) => withTranscript(box, words));
        setHeard(true);
        discard();
      } catch (e) {
        if (toRustMessage(e).key !== STOPPED) throw e;
      }
    });
    setHearing(false);
  }

  function write(value: string) {
    setText(value);
    if (heard && !value.trim() && current) {
      setHeard(false);
      discardTranscript(current).catch((e) => setError(toRustMessage(e)));
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void send();
    }
  }

  const actions: CardActions | null =
    current && !readOnly
      ? {
          decide: (token, confirm) => run(() => decide(current, token, confirm, calendar)),
          undo: (token) =>
            run(async () => {
              await undoBooking(current, token);
              setChat((state) => spendUndo(state, token));
            }),
          recheck: (token) => run(() => recheckCard(current, token, calendar)),
          say: (words) => run(() => sendMessage(current, words, [], calendar, language.code)),
          busy: running,
          blocked: access.blocked,
        }
      : null;

  const askDelete = (conversation: ConversationItem) =>
    setConfirm({
      title: t("assistant.deleteConversation"),
      description: t("assistant.deleteDialog.description", { title: conversation.title || t("assistant.untitled") }),
      confirm: t("payments.deleteDialog.confirm"),
      action: async () => {
        await deleteConversation(conversation.id);
        if (conversation.id !== currentRef.current) return;
        setCurrent(null);
        setChat(EMPTY_CHAT);
      },
    });

  const stop = running && current && (
    <Button variant="outline" onClick={() => void stopTurn(current)}>
      <SquareIcon />
      {t("assistant.stop")}
    </Button>
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 md:flex-row">
      <aside className="flex max-h-[30%] shrink-0 flex-col gap-2 md:max-h-none md:w-64" aria-label={t("assistant.conversations")}>
        <Button variant="outline" onClick={() => void start()} disabled={running || access.blocked}>
          <PlusIcon />
          {t("assistant.newConversation")}
        </Button>
        {conversations === null ? (
          <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground" />
        ) : conversations.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("assistant.noConversations")}</p>
        ) : (
          // The margin and padding leave room for the focus ring, which scrolling areas cut off.
          <ul className="-m-1 flex min-h-0 flex-col gap-1 overflow-y-auto p-1">
            {conversations.map((c) => (
              <li key={c.id} className="flex items-center gap-1">
                <Button
                  variant={c.id === current ? "secondary" : "ghost"}
                  className="min-w-0 flex-1 justify-start truncate"
                  disabled={running}
                  onClick={() => void open(c.id)}
                >
                  {c.origin === "phone" && (
                    <>
                      <SmartphoneIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                      <span className="sr-only">{t("mobile.readOnly.badge")}</span>
                    </>
                  )}
                  <span className="truncate">{c.title || t("assistant.untitled")}</span>
                </Button>
                <Button
                  size="icon"
                  variant="ghost"
                  aria-label={t("assistant.deleteConversation")}
                  title={t("assistant.deleteConversation")}
                  disabled={running || c.id === attached}
                  onClick={() => askDelete(c)}
                >
                  <Trash2Icon />
                </Button>
              </li>
            ))}
            {older && <li ref={listEndRef} className="h-px shrink-0" aria-hidden />}
          </ul>
        )}
        <ConfirmDialog
          request={confirm}
          onClose={() => setConfirm(null)}
          onDone={() => {
            setConfirm(null);
            reload();
          }}
        />
      </aside>

      <section
        className={cn("flex min-h-0 min-w-0 max-w-[720px] flex-1 flex-col gap-3 rounded-lg", dragging && "outline-2 outline-offset-4 outline-primary outline-dashed")}
        onDragOver={(event) => {
          if (!attachable || !event.dataTransfer.types.includes("Files")) return;
          event.preventDefault();
          event.dataTransfer.dropEffect = "copy";
          setDragging(true);
        }}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDragging(false);
        }}
        onDrop={(event) => {
          setDragging(false);
          if (!attachable || event.dataTransfer.files.length === 0) return;
          event.preventDefault();
          attach([...event.dataTransfer.files]);
        }}
      >
        {readOnly && (
          <Badge variant="outline" className="self-start">
            <SmartphoneIcon aria-hidden />
            {t("mobile.readOnly.openOnPhone")}
          </Badge>
        )}
        <div
          ref={messagesRef}
          className="-m-1 flex min-h-20 flex-1 flex-col gap-3 overflow-y-auto p-1 *:shrink-0"
          aria-live="polite"
          onScroll={({ currentTarget: box }) => {
            atEnd.current = box.scrollHeight - box.scrollTop - box.clientHeight < AT_END_PX;
          }}
        >
          {chat.items.map((item) => (
            <ChatLine key={item.id} item={item} actions={actions} />
          ))}
          {running && !hearing && (
            <p className="flex items-center gap-2 text-sm text-muted-foreground">
              <LoaderCircleIcon className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
              {chat.working ? (t as unknown as DynamicT)(workingKey(chat.working)) : t("assistant.thinking")}
            </p>
          )}
        </div>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {access.foot === "off" || access.foot === "askOwner" ? (
          <OffBand foot={access.foot} onRead={onReadText} stop={stop} />
        ) : access.foot === "none" ? (
          stop && <div>{stop}</div>
        ) : readOnly ? (
          <div className="flex items-start gap-2 rounded-lg border bg-muted/60 p-3 text-sm" role="status">
            <SmartphoneIcon className="mt-0.5 size-4 shrink-0 text-primary" aria-hidden />
            <p>
              <span className="block font-semibold">{t("mobile.readOnly.title")}</span>
              {t("mobile.readOnly.notice")}
            </p>
          </div>
        ) : chat.ended ? (
          <div className="flex flex-col items-start gap-2 rounded-lg border p-3">
            <p className="text-sm">{t("assistant.ended")}</p>
            <Button onClick={() => void start(text)} disabled={access.blocked}>
              {t("assistant.startNew")}
            </Button>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {offline && (
              <p className="flex items-center gap-2 text-sm text-muted-foreground">
                <CloudOffIcon className="size-4 shrink-0" aria-hidden />
                {t("assistant.offline")}
              </p>
            )}
            {voice.state.kind !== "none" ? (
              <VoicePanel voice={voice} hearing={hearing} disabled={running || locked} onTranscribe={(clip) => void hear(clip)} stop={stop} />
            ) : (
              <>
                {heard && (
                  <p className="text-sm" role="status">
                    {t(tooLong ? "assistant.voice.shorten" : "assistant.voice.check")}
                  </p>
                )}
                <PhotoStrip control={photos} disabled={running} onRemoved={() => boxRef.current?.focus()} />
                <Textarea
                  ref={boxRef}
                  value={text}
                  onPaste={(event) => {
                    // Copied text can come with a picture of itself: then the text counts.
                    if (!attachable || event.clipboardData.files.length === 0 || event.clipboardData.getData("text/plain")) return;
                    event.preventDefault();
                    attach([...event.clipboardData.files]);
                  }}
                  onChange={(e) => write(e.target.value)}
                  onKeyDown={onKeyDown}
                  placeholder={t("assistant.placeholder")}
                  aria-label={t("assistant.placeholder")}
                  aria-describedby={locked && access.line ? ACCESS_LINE_ID : undefined}
                  maxLength={MAX_MESSAGE_CHARS}
                  rows={3}
                  className="max-h-[min(10rem,25svh)]"
                  disabled={locked}
                />
                <div className="flex gap-2">
                  <Button onClick={() => void send()} disabled={!sendable}>
                    {t("assistant.send")}
                  </Button>
                  {voiceUsable && <RecordButton voice={voice} disabled={running || locked} />}
                  {(maxPhotos > 0 || voiceUsable) && (
                    <AttachButton photos={maxPhotos > 0} audio={voiceUsable} disabled={running || locked} onFiles={attach} />
                  )}
                  {stop}
                  {!running && !locked && current && retryOffered(chat) && (
                    <Button variant="outline" onClick={() => void run(() => retryTurn(current, calendar))}>
                      <RotateCcwIcon />
                      {t("assistant.retry")}
                    </Button>
                  )}
                </div>
              </>
            )}
          </div>
        )}
        {access.foot === "chat" && <p className="text-xs text-muted-foreground">{t("assistant.notice")}</p>}
      </section>
    </div>
  );
}

interface CardActions {
  decide: (token: string, confirm: boolean) => Promise<void>;
  undo: (token: string) => Promise<void>;
  /** «بررسی دوباره»: syncs and checks a card again. */
  recheck: (token: string) => Promise<void>;
  /** Sends a chosen date or time as the colleague's next message. */
  say: (words: string) => Promise<void>;
  busy: boolean;
  /** The assistant is off or may be: only what sends nothing to the AI can be done (AC-133). */
  blocked: boolean;
}

function ChatLine({ item, actions }: { item: ChatItem; actions: CardActions | null }) {
  const { t } = useTranslation();
  const dt = t as unknown as DynamicT;
  switch (item.kind) {
    case "user":
      return (
        <div className="ms-auto flex max-w-[85%] flex-col gap-1 rounded-lg bg-muted px-3 py-2 text-sm">
          {item.images > 0 && <PhotoCount count={item.images} />}
          {item.text && <p className="whitespace-pre-wrap">{item.text}</p>}
        </div>
      );
    case "assistant":
      return (
        <div className="flex flex-col gap-1">
          <span className="flex items-center gap-1 text-xs text-muted-foreground">
            <SparklesIcon className="size-3" aria-hidden />
            {t("assistant.title")}
          </span>
          {/* Plain text only (FR-49): never Markdown, HTML or links. */}
          <p className="whitespace-pre-wrap text-sm">{item.text}</p>
        </div>
      );
    case "notice":
      return (
        <p className="flex items-center gap-2 text-sm text-amber-700 dark:text-amber-400">
          <TriangleAlertIcon className="size-4 shrink-0" aria-hidden />
          {dt(item.key)}
        </p>
      );
    case "step":
      return (
        <p className="flex items-center gap-2 text-xs text-muted-foreground">
          <CheckIcon className="size-3 shrink-0" aria-hidden />
          {dt(`assistant.log.tools.${item.tool}`)}
        </p>
      );
    case "past":
      return (
        <p className="text-xs text-muted-foreground">
          {dt(`assistant.log.tools.${item.tool}`)} · {dt(`assistant.log.outcomes.${item.outcome}`)}
        </p>
      );
    case "card":
      return <ActionCard card={item.card} actions={actions} />;
  }
}

/** «۲ تصویر»: all that is kept of the photos of a message (FR-13). */
function PhotoCount({ count }: { count: number }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  return (
    <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
      <ImageIcon className="size-3.5 shrink-0" aria-hidden />
      {t("assistant.photo.count", { count, number: new Intl.NumberFormat(language.code).format(count) })}
    </p>
  );
}

function ActionCard({ card, actions }: { card: AssistantCard; actions: CardActions | null }) {
  const { t } = useTranslation();
  const dt = t as unknown as DynamicT;
  const formatDate = useFormatDate();
  const ref = useRef<HTMLDivElement>(null);
  const waits = card.type === "confirm" || card.type === "chooser";
  // Q-2: a new card that waits takes the focus itself, never its confirm button. It does not
  // scroll: the messages follow it, unless the user scrolled up.
  useEffect(() => {
    if (waits) ref.current?.focus({ preventScroll: true });
  }, [waits, card]);
  const busy = !actions || actions.busy || actions.blocked;

  const frame = (tone: "pending" | "danger" | "done" | "plain", children: ReactNode) => (
    <Card
      ref={ref}
      tabIndex={-1}
      className={cn(
        "outline-none focus-visible:ring-2",
        tone === "pending" && "ring-1 ring-primary",
        tone === "danger" && "ring-1 ring-destructive",
        tone === "done" && "ring-1 ring-emerald-500",
      )}
    >
      <CardContent className="flex flex-col gap-2 text-sm">{children}</CardContent>
    </Card>
  );

  switch (card.type) {
    case "patient":
      return frame(
        "plain",
        <>
          <Patient patient={card.patient} />
          {card.alerts.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {card.alerts.map((alert) => (
                <AlertChip key={alert.entryId} alert={alert} />
              ))}
            </div>
          )}
          <PatientFile patientId={card.patient.id} />
        </>,
      );
    case "appointments":
      return frame(
        "plain",
        card.rows.length === 0 ? (
          <p className="text-muted-foreground">{t("assistant.cards.appointments.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y">
            {card.rows.map((row) => (
              <li key={row.id} className="flex flex-wrap gap-x-3 py-1">
                <span className="font-medium">{`${row.patient.firstName} ${row.patient.lastName}`}</span>
                <Slot slot={row.slot} />
              </li>
            ))}
          </ul>
        ),
      );
    case "notFound":
      return frame("plain", <NotFound firstName={card.firstName} lastName={card.lastName} />);
    case "tooMany":
      return frame("plain", <p>{t("assistant.cards.tooMany")}</p>);
    case "chooser":
      return frame(
        "pending",
        <>
          <p className="font-medium">{t("assistant.cards.chooser.title")}</p>
          {/* T6: a row with a booking shows everything a confirmation card would and books in one click;
              no button takes the focus, so Enter never books. */}
          {card.rows.map((row) => (
            <div key={row.token} className="flex flex-wrap items-center justify-between gap-2 rounded-md border p-2">
              <div className="flex flex-col gap-1">
                <Patient patient={row.patient} />
                {row.booking && <Slot slot={row.booking} />}
                {row.warnings.length > 0 && (
                  <p className="flex items-center gap-1 text-amber-700 dark:text-amber-400">
                    <TriangleAlertIcon className="size-4 shrink-0" aria-hidden />
                    {row.warnings.map((reason) => dt(`assistant.reasons.${reason}`)).join(" ")}
                  </p>
                )}
              </div>
              {actions && (
                <Button size="sm" variant="outline" disabled={busy} onClick={() => void actions.decide(row.token, true)}>
                  {row.booking ? t("assistant.cards.chooser.book") : t("assistant.cards.chooser.choose")}
                </Button>
              )}
            </div>
          ))}
          {actions ? (
            <Button size="sm" variant="ghost" className="self-start" disabled={busy} onClick={() => void actions.decide(card.noneToken, true)}>
              {t("assistant.cards.chooser.none")}
            </Button>
          ) : (
            <OnPhone />
          )}
        </>,
      );
    case "confirm": {
      const danger = card.action === "cancel";
      const confirmLabel = danger
        ? t("assistant.cards.confirm.cancelAppointment")
        : card.clash
          ? t("assistant.cards.confirm.bookAnyway")
          : card.action === "move"
            ? t("assistant.cards.confirm.move")
            : t("assistant.cards.confirm.book");
      return frame(
        danger ? "danger" : "pending",
        <>
          <p className="font-medium">{dt(`assistant.cards.confirm.title.${card.action}`)}</p>
          <p className="text-muted-foreground">
            {card.changed
              ? t("assistant.cards.confirm.changed")
              : card.reasons.length > 0
                ? card.reasons.map((reason) => dt(`assistant.reasons.${reason}`)).join(" ")
                : t("assistant.cards.confirm.default")}
          </p>
          <Patient patient={card.patient} />
          {card.current && (
            <p className={cn(card.proposed && "line-through")}>
              {card.proposed && `${t("assistant.cards.confirm.now")}: `}
              <Slot slot={card.current} />
            </p>
          )}
          {card.proposed && (
            <p>
              {card.current && `${t("assistant.cards.confirm.after")}: `}
              <Slot slot={card.proposed} />
            </p>
          )}
          {card.clash && <Clash clash={card.clash} />}
          {card.lastSyncedAt !== null && (
            <div className="flex gap-2 rounded-md border-s-4 border-amber-500 bg-amber-50 p-2 dark:bg-amber-950/30">
              <CloudOffIcon className="size-4 shrink-0" aria-hidden />
              <div>
                <p>{t("assistant.cards.notChecked")}</p>
                <p className="text-muted-foreground">
                  {card.lastSyncedAt > 0
                    ? t("assistant.cards.lastSync", { when: formatDate(card.lastSyncedAt * 1000, { dateStyle: "medium", ...TIME }) })
                    : t("assistant.cards.neverSynced")}
                </p>
              </div>
            </div>
          )}
          {!actions ? (
            <OnPhone />
          ) : (
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              variant={danger ? "destructive" : card.clash ? "outline" : "default"}
              disabled={busy}
              onClick={() => void actions?.decide(card.token, true)}
            >
              {confirmLabel}
            </Button>
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => void actions?.decide(card.token, false)}>
              {danger ? t("assistant.cards.confirm.back") : t("assistant.cards.confirm.dismiss")}
            </Button>
            {card.lastSyncedAt !== null && (
              <Button size="sm" variant="ghost" disabled={busy} onClick={() => void actions?.recheck(card.token)}>
                <RefreshCwIcon />
                {t("assistant.cards.confirm.recheck")}
              </Button>
            )}
          </div>
          )}
        </>,
      );
    }
    case "done":
      return frame(
        "done",
        <>
          <p className="font-medium">{dt(`assistant.cards.done.${card.action}`)}</p>
          {card.automatic && <Badge variant="secondary" className="self-start">{t("assistant.cards.done.automatic")}</Badge>}
          {card.already && <p className="text-muted-foreground">{t("assistant.cards.done.already")}</p>}
          <Patient patient={card.patient} />
          <Slot slot={card.slot} />
          {actions && card.undoToken && card.undoUntil !== null && (
            <Undo until={card.undoUntil} busy={actions.busy} onUndo={() => void actions.undo(card.undoToken ?? "")} />
          )}
          <PatientFile patientId={card.patient.id} />
        </>,
      );
    case "cancelled":
      return frame("plain", <p>{dt(`assistant.cards.cancelled.${card.action}`)}</p>);
    case "denied":
      return frame("plain", <p>{t("assistant.cards.denied", { permission: dt(`roles.permissions.${card.permission}`) })}</p>);
    case "failed":
      return frame("plain", <p>{dt(card.key)}</p>);
    case "dateChoice":
    case "timeChoice":
      return frame(
        "pending",
        <>
          <p className="font-medium">{dt(`assistant.cards.${card.type}`)}</p>
          {!actions ? (
            <OnPhone />
          ) : (
          <div className="flex flex-wrap gap-2">
            {card.options.map((option) => {
              const label =
                card.type === "dateChoice" ? formatDate(new Date(`${option}T12:00`), { dateStyle: "full" }) : option;
              return (
                <Button key={option} size="sm" variant="outline" disabled={busy} onClick={() => void actions?.say(label)}>
                  {label}
                </Button>
              );
            })}
          </div>
          )}
        </>,
      );
  }
}

/** In place of a card's buttons while the phone has the conversation open (mobile FR-29d). */
function OnPhone() {
  const { t } = useTranslation();
  return (
    <p className="flex items-center gap-2 text-muted-foreground">
      <SmartphoneIcon className="size-4 shrink-0" aria-hidden />
      {t("mobile.readOnly.card")}
    </p>
  );
}

function Patient({ patient }: { patient: PatientView }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const details = [
    patient.fatherName && t("assistant.cards.patient.father", { name: patient.fatherName }),
    patient.fileNumber !== null && t("assistant.cards.patient.fileNumber", { number: patient.fileNumber }),
    patient.maskedPhone && t("assistant.cards.patient.phone", { phone: patient.maskedPhone }),
    patient.nextAppointment !== null &&
      t("assistant.cards.patient.next", { when: formatDate(patient.nextAppointment, { dateStyle: "medium", ...TIME }) }),
  ].filter(Boolean);
  return (
    <div>
      <p className="font-medium">{`${patient.firstName} ${patient.lastName}`}</p>
      {details.length > 0 && <p className="text-muted-foreground">{details.join(" · ")}</p>}
    </div>
  );
}

/** «پرونده‌ی بیمار»: the patient's page, for colleagues who may open it. */
function PatientFile({ patientId }: { patientId: string }) {
  const { t } = useTranslation();
  const session = useSession();
  if (!can(session, "patients.view")) return null;
  return (
    <Button asChild variant="link" size="sm" className="self-start px-0">
      <Link to="/patients/$patientId" params={{ patientId }}>
        {t("assistant.cards.openFile")}
      </Link>
    </Button>
  );
}

/** FR-30: «ثبت بیمار جدید» opens the existing form with the names from the colleague's own text; only its save button saves. */
function NotFound({ firstName, lastName }: { firstName: string; lastName: string }) {
  const { t } = useTranslation();
  const session = useSession();
  const [adding, setAdding] = useState(false);
  const [saved, setSaved] = useState<Patient | null>(null);
  return (
    <>
      <p className="font-medium">{t("assistant.cards.notFound.title")}</p>
      {(firstName || lastName) && <p>{`${firstName} ${lastName}`.trim()}</p>}
      {saved ? (
        <PatientFile patientId={saved.id} />
      ) : can(session, "patients.create") ? (
        <Button variant="outline" size="sm" className="self-start" onClick={() => setAdding(true)}>
          <PlusIcon />
          {t("assistant.cards.notFound.create")}
        </Button>
      ) : null}
      <PatientDialog
        open={adding}
        onOpenChange={setAdding}
        initialName={{ firstName, lastName }}
        onSaved={(patient) => {
          setAdding(false);
          setSaved(patient);
        }}
      />
    </>
  );
}

/** Repaints once a minute until `until` (unix milliseconds), then stops. */
function useMinuteClock(until: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (now >= until) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.min(MINUTE_MS, until - now));
    return () => clearTimeout(timer);
  }, [until, now]);
  return now;
}

/** «برگرداندن» with its deadline; at the deadline the button goes and the expiry line stays (Rust refuses later undos). */
function Undo({ until, busy, onUndo }: { until: number; busy: boolean; onUndo: () => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const now = useMinuteClock(until);
  if (now >= until) return <p className="text-muted-foreground">{t("assistant.cards.undoExpired")}</p>;
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button size="sm" variant="outline" disabled={busy} onClick={onUndo}>
        {t("assistant.cards.undo")}
      </Button>
      <span className="text-muted-foreground">
        {t("assistant.cards.undoUntil", { time: formatDate(until, TIME), minutes: Math.ceil((until - now) / MINUTE_MS) })}
      </span>
    </div>
  );
}

function Slot({ slot }: { slot: SlotView }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <span>
      {formatDate(slot.at, { dateStyle: "full" })} · {formatDate(slot.at, TIME)} ·{" "}
      {slot.doctorName || t("appointments.noDoctor")}
    </span>
  );
}

function Clash({ clash }: { clash: ClashView }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <div className="flex flex-col gap-1 rounded-md border-s-4 border-amber-500 bg-amber-50 p-2 dark:bg-amber-950/30">
      <p>
        {clash.kind === "doctor"
          ? t("assistant.cards.clash.doctor", {
              patient: [clash.patientName, clash.fileNumber !== null && t("assistant.cards.patient.fileNumber", { number: clash.fileNumber })]
                .filter(Boolean)
                .join(" · "),
            })
          : t("assistant.cards.clash.patient")}
      </p>
      <Slot slot={clash.slot} />
      {clash.kind === "doctor" && clash.taken.length > 0 && (
        <p className="text-muted-foreground">
          {t("assistant.cards.clash.taken", { times: clash.taken.map((at) => formatDate(at, TIME)).join(" · ") })}
        </p>
      )}
    </div>
  );
}

function ActionLog() {
  const { t } = useTranslation();
  const dt = t as unknown as DynamicT;
  const formatDate = useFormatDate();
  const [rows, setRows] = useState<LoggedAction[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  useEffect(() => {
    listActions(0).then(setRows, (e) => setError(toRustMessage(e)));
  }, []);

  if (error) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }
  if (rows === null) return <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground" />;
  if (rows.length === 0) return <p className="text-sm text-muted-foreground">{t("assistant.log.empty")}</p>;
  return (
    <ul
      className="flex min-h-0 flex-col divide-y overflow-y-auto rounded-lg border text-sm outline-none *:shrink-0 focus-visible:ring-2 focus-visible:ring-ring"
      tabIndex={0}
      aria-label={t("assistant.tabs.log")}
    >
      {rows.map((row, index) => (
        <li key={index} className="flex flex-wrap gap-x-3 gap-y-1 p-3">
          <span className="text-muted-foreground">{formatDate(row.recordedAt, { dateStyle: "medium", ...TIME })}</span>
          <span className="font-medium">{row.colleague}</span>
          {/* A phone event is its outcome alone, after the icon. */}
          {row.tool === PHONE_EVENT ? (
            <SmartphoneIcon className="size-4 shrink-0 self-center text-muted-foreground" aria-hidden />
          ) : (
            <span>{dt(`assistant.log.tools.${row.tool}`)}</span>
          )}
          {(row.patientName || row.fileNumber !== null) && (
            <span>
              {[row.patientName, row.fileNumber !== null && t("assistant.cards.patient.fileNumber", { number: row.fileNumber })]
                .filter(Boolean)
                .join(" · ")}
            </span>
          )}
          {row.scheduledAt !== null && <span>{formatDate(row.scheduledAt, { dateStyle: "medium", ...TIME })}</span>}
          <span>{dt(`assistant.log.outcomes.${row.outcome}`)}</span>
          {row.outcome === "succeeded" && (
            <span className="text-muted-foreground">{row.confirmed ? t("assistant.log.confirmed") : t("assistant.log.automatic")}</span>
          )}
          {row.missingPermission && <span>{dt(`roles.permissions.${row.missingPermission}`)}</span>}
          {row.origin === "phone" && row.tool !== PHONE_EVENT && (
            <Badge variant="outline">
              <SmartphoneIcon aria-hidden />
              {t("mobile.readOnly.badge")}
            </Badge>
          )}
        </li>
      ))}
    </ul>
  );
}
