import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import {
  CheckIcon,
  CloudOffIcon,
  ImageIcon,
  InfoIcon,
  LoaderCircleIcon,
  PlusIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  SmartphoneIcon,
  SparklesIcon,
  SquareIcon,
  TriangleAlertIcon,
} from "lucide-react";
import { Link } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { useDemo } from "@/auth/demo";
import { can, useSession } from "@/auth/store";
import { useCalendar, useFormatDate } from "@/i18n/calendar";
import { useFormatMoney, useFormatRials } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  decide,
  deleteConversation,
  discardTranscript,
  listActions,
  listConversations,
  newConversation,
  onAssistantEvents,
  onAssistantIdle,
  openConversation,
  payInForm,
  recheckCard,
  recordPayment,
  retryTurn,
  sendMessage,
  stopTurn,
  suggestMessages,
  transcribe,
  undoAction,
  type ConversationItem,
  type LoggedAction,
} from "@/lib/assistant";
import { accessView, beginsWithText, shownBalance, type AccessView } from "@/lib/assistant-access";
import {
  applyEvent,
  EMPTY_CHAT,
  fromOpened,
  retryOffered,
  spendUndo,
  workingKey,
  type AssistantCard,
  type ChatItem,
  type ChatState,
  type ClashView,
  type SlotView,
} from "@/lib/assistant-chat";
import { photoData, sortFiles, type Photo } from "@/lib/assistant-photo";
import { MAX_MESSAGE_CHARS, STOPPED, withTranscript, type VoiceClip } from "@/lib/assistant-voice";
import { attachedConversation, onPhoneConversation, onPhoneDeleted } from "@/lib/mobile";
import type { Patient as SavedPatient } from "@/lib/patients";
import { SPEECH_LANGUAGE, useSpeechModel } from "@/lib/speech-model";
import { useAssistantAccess } from "@/lib/use-assistant-access";
import { usePhoneConnected } from "@/lib/use-phone-connected";
import { usePhotos } from "@/lib/use-photos";
import { useVoiceClip } from "@/lib/use-voice-clip";
import { cn } from "@/lib/utils";
import { ACCESS_LINE_ID, AccessBar, AccessLineText, DisclosureDialog, OffBand } from "@/components/assistant-access";
import { AttachButton, PhotoStrip, SentPhotos } from "@/components/assistant-attachments";
import { CardFrame, OnPhone, Patient, PatientFile, TIME, Undo, type CardActions } from "@/components/assistant-card-parts";
import { ConversationList, FoldedConversations, useFoldedList, type ConversationListProps } from "@/components/assistant-conversations";
import { MemberFormCard } from "@/components/assistant-member-card";
import { PaymentCard } from "@/components/assistant-payment-card";
import { AssistantSettings, PhoneRow } from "@/components/assistant-settings";
import { RecordButton, VoicePanel } from "@/components/assistant-voice";
import { PatientDialog } from "@/components/patient-dialog";
import { AlertChip } from "@/components/patient-medical-card";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";

// Keys built at runtime from Rust's codes; i18next cannot type-check them.
type DynamicT = (key: string, options?: Record<string, unknown>) => string;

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
 * /assistant: the smart assistant. The colleague's own conversations, one conversation, and the message
 * box. Everything shown comes from Rust events; a card's button sends back only its token, and
 * only a click (or keyboard activation of that button) confirms: Enter in the box never does (FR-39).
 * The clinic owner turns it on and off in its settings (src/lib/assistant-access.ts).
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
  const shown = accessView(access.state, { isOwner, offline });
  const balance = shownBalance(access.state, isOwner);
  const formatRials = useFormatRials();
  const phone = usePhoneConnected();

  const lineRef = useRef<HTMLParagraphElement>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const settingsRef = useRef<HTMLButtonElement>(null);
  const [dialog, setDialog] = useState<"settings" | "text" | null>(null);
  const hasSettings = shown.bar !== null || balance !== null || phone;
  // Otherwise it would open by itself once there is something in it again.
  if (!hasSettings && dialog === "settings") setDialog(null);
  /** The button that opened the text, and whether the assistant was turned on since. */
  const opened = useRef<{ by: HTMLElement | null; turnedOn: boolean }>({ by: null, turnedOn: false });
  function openText() {
    const by = dialog === "settings" ? settingsRef.current : (document.activeElement as HTMLElement | null);
    opened.current = { by, turnedOn: false };
    setDialog("text");
  }
  // Only the first answer after the page opened counts; turning it off here later does not open the text.
  const begun = useRef(false);
  const known = access.state.status === "known";
  const textFirst = beginsWithText(access.state, shown);
  useEffect(() => {
    if (!known || begun.current) return;
    begun.current = true;
    if (textFirst) openText();
  }, [known, textFirst]);
  const closeText = useCallback((turnedOn: boolean) => {
    opened.current.turnedOn = turnedOn;
    setDialog(null);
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

  // In the settings while they are open, so that the result of a click there is seen there.
  const line = shown.line && <AccessLineText line={shown.line} ref={lineRef} />;
  return (
    // Both tabs fill the page and scroll inside themselves.
    <div className="flex w-full max-w-5xl flex-col gap-3" data-page-align="fill">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <h1 className="flex items-center gap-2 text-lg font-semibold">
          <SparklesIcon className="size-5 text-primary" aria-hidden />
          {t("assistant.title")}
        </h1>
        <div className="ms-auto flex flex-wrap items-center gap-1">
          {audit && (
            <>
              <Button size="sm" variant={view === "chat" ? "secondary" : "ghost"} onClick={() => setView("chat")}>
                {t("assistant.tabs.chat")}
              </Button>
              <Button
                size="sm"
                variant={view === "log" ? "secondary" : "ghost"}
                onClick={() => setView("log")}
                data-guide={t("guide.assistant.log")}
              >
                {t("assistant.tabs.log")}
              </Button>
            </>
          )}
          {hasSettings && (
            <AssistantSettings
              open={dialog === "settings"}
              onOpenChange={(open) => setDialog(open ? "settings" : null)}
              keepFocus={dialog === "text"}
              phone={phone}
              triggerRef={settingsRef}
            >
              {line}
              {shown.bar && (
                <AccessBar
                  bar={shown.bar}
                  onRead={openText}
                  onTurnOff={() => void turnOff()}
                />
              )}
              {balance !== null && (
                <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
                  {t("assistant.access.balance", { amount: formatRials(balance) })}
                  <Button asChild size="sm" variant="outline">
                    <Link to="/subscription">{t("assistant.access.topUp")}</Link>
                  </Button>
                </div>
              )}
              {phone && <PhoneRow />}
            </AssistantSettings>
          )}
        </div>
      </div>
      {dialog !== "settings" && line}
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
      <DisclosureDialog open={dialog === "text"} access={access} onClose={closeText} onRestoreFocus={restoreFocus} />
    </div>
  );
}

interface ChatProps {
  access: AccessView;
  /** Recordings can be sent now (`AssistantAccess`). */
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
  /** The conversation that was open here was deleted from the phone; said until something else is opened. */
  const [deletedOnPhone, setDeletedOnPhone] = useState(false);
  // Read by the event listener: set before a command runs, so no event of a new conversation is missed.
  const currentRef = useRef<string | null>(null);
  const setCurrent = useCallback((id: string | null) => {
    currentRef.current = id;
    setCurrentState(id);
    setDeletedOnPhone(false);
  }, []);
  const [chat, setChat] = useState<ChatState>(EMPTY_CHAT);
  const [text, setText] = useState("");
  const [running, setRunning] = useState(false);
  // A command of this page runs. What runs without one was started before the page was left and opened again.
  const commanding = useRef(false);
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

  const [pageRef, folded] = useFoldedList();
  // A recording or picked file, and whether it is being turned into text or its text is in the box.
  const voice = useVoiceClip(setError);
  const speechModel = useSpeechModel();
  // Also before the speech model is here: the button then offers to download it.
  const recordable = voiceUsable || (language.code === SPEECH_LANGUAGE && !!(speechModel.installedVersion ?? speechModel.offer));
  // The demo has no server, so nothing can be sent; turning speech into text works without one.
  const voiceOnly = useDemo().active && recordable;
  const voiceLocked = locked && !voiceOnly;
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
  // The photos of the message being sent, for its line in the chat.
  const sentPhotos = useRef<Photo[]>([]);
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
    if (!box || !atEnd.current) return;
    box.scrollTop = box.scrollHeight;
    // A card that waits and is taller than the box shows its top: whom and what it is about.
    const last = box.lastElementChild;
    const hidden = last?.hasAttribute("data-waits") ? box.getBoundingClientRect().top - last.getBoundingClientRect().top : 0;
    if (hidden > 0) box.scrollTop -= hidden;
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
  const readOlder = useCallback(() => {
    pages.current += 1;
    reload();
  }, [reload]);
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
        const opened = await openConversation(conversation);
        if (conversation === currentRef.current) setChat(fromOpened(opened));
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
    onPhoneDeleted((conversation) => {
      reload();
      if (conversation !== currentRef.current) return;
      // What is typed stays (mobile FR-34).
      setCurrent(null);
      setChat(EMPTY_CHAT);
      setDeletedOnPhone(true);
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [reload, setCurrent]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onAssistantEvents((conversation, event) => {
      if (conversation !== currentRef.current) return;
      // The box empties once Rust took the text, so an ended conversation keeps it (AC-83).
      if (event.kind === "sent") {
        setText("");
        setHeard(false);
        if (!commanding.current && conversation !== attachedRef.current) setRunning(true);
        if (event.images) clearPhotos();
        atEnd.current = true;
        // Its first message puts a new conversation into the list.
        reload();
      }
      const shown = event.kind === "sent" ? { ...event, photos: sentPhotos.current } : event;
      setChat((state) => applyEvent(state, shown));
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [clearPhotos, reload]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onAssistantIdle((conversation) => {
      if (conversation === currentRef.current && !commanding.current) setRunning(false);
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  // An empty new conversation suggests what to write. It goes without when the assistant gives nothing.
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const empty = current === null && chat.items.length === 0 && access.foot === "chat" && !locked;
  useEffect(() => {
    if (!empty) return;
    // Rust answers a second call for the same facts with nothing while the first one runs.
    suggestMessages(calendar, language.code).then(
      (sentences) => sentences.length > 0 && setSuggestions(sentences),
      () => {},
    );
    return () => setSuggestions([]);
  }, [empty, calendar, language.code]);

  /** Runs a turn command; the box stays locked until it waits for a click or ends. */
  const run = useCallback(
    async (work: () => Promise<void>) => {
      commanding.current = true;
      setRunning(true);
      setError(null);
      try {
        await work();
      } catch (e) {
        setError(toRustMessage(e));
      } finally {
        commanding.current = false;
        setRunning(false);
        reload();
      }
    },
    [reload],
  );

  async function open(id: string) {
    setError(null);
    try {
      const opened = await openConversation(id);
      setChat(fromOpened(opened));
      setRunning(opened.running && id !== attachedRef.current);
      atEnd.current = true;
      setCurrent(id);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  /** Shows an empty conversation; it is stored only once something is sent in it (`conversation`). */
  function start(carried = "") {
    setError(null);
    setChat(EMPTY_CHAT);
    setCurrent(null);
    // AC-83: unsent text moves to the new conversation; nothing is sent by itself.
    setText(carried);
  }

  /** The open conversation, or a new one; null if nothing may be sent (any more). */
  async function conversation(): Promise<string | null> {
    const id = current ?? (await newConversation().catch((e) => void setError(toRustMessage(e))));
    if (!id || (lockedRef.current && !voiceOnly)) return null;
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

  /** Sends `words` with the photos of the message. */
  async function deliver(id: string, words: string) {
    sentPhotos.current = photos.photos;
    try {
      await sendMessage(id, words, photos.photos.map(photoData), calendar, language.code);
    } finally {
      sentPhotos.current = [];
    }
  }

  async function send() {
    if (!sendable) return;
    const id = await conversation();
    if (id) await run(() => deliver(id, message));
  }

  async function stopRunning(id: string) {
    await stopTurn(id).catch((e) => setError(toRustMessage(e)));
    if (!commanding.current) setRunning(false);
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

  /**
   * The words go into the box. Those the colleague just spoke are sent at once, if they can be; the others are
   * read and sent by hand. The recording is kept if there are no words.
   */
  async function hear(clip: VoiceClip) {
    if (running || voiceLocked) return;
    const id = await conversation();
    if (!id) return;
    setHearing(true);
    await run(async () => {
      let words: string;
      try {
        words = withTranscript(text, await transcribe(id, clip, calendar, language.code));
      } catch (e) {
        if (toRustMessage(e).key !== STOPPED) throw e;
        return;
      } finally {
        setHearing(false);
      }
      setText(words);
      setHeard(true);
      discard();
      if (clip.source === "recorded" && words.length <= MAX_MESSAGE_CHARS && !lockedRef.current) await deliver(id, words);
    });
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
          decide: (token, confirm) => {
            // The card's answer follows below, also when only the top of a tall card was in sight.
            atEnd.current = true;
            return run(() => decide(current, token, confirm, calendar));
          },
          undo: (token) =>
            run(async () => {
              await undoAction(current, token);
              setChat((state) => spendUndo(state, token));
            }),
          recheck: (token) => run(() => recheckCard(current, token, calendar)),
          pay: async (token, click) => {
            let failure: RustMessage | null = null;
            atEnd.current = true;
            await run(() =>
              recordPayment(current, token, click, calendar).catch((e) => {
                failure = toRustMessage(e);
              }),
            );
            return failure;
          },
          payInForm: (token, method) => run(() => payInForm(current, token, method, calendar)),
          replace: (callId, card) => setChat((state) => applyEvent(state, { kind: "card", callId, card })),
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

  const list: ConversationListProps = {
    conversations,
    older,
    onOlder: readOlder,
    current,
    attached,
    running,
    blocked: access.blocked,
    onStart: () => start(),
    onOpen: (id) => void open(id),
    onDelete: askDelete,
  };

  const stop = running && current && (
    <Button variant="outline" onClick={() => void stopRunning(current)}>
      <SquareIcon />
      {t("assistant.stop")}
    </Button>
  );

  return (
    <div ref={pageRef} className="flex min-h-0 flex-1 gap-3">
      {!folded && (
        <aside className="flex w-64 shrink-0 flex-col gap-2" aria-label={t("assistant.conversations")}>
          <ConversationList {...list} />
        </aside>
      )}
      <ConfirmDialog
        request={confirm}
        onClose={() => setConfirm(null)}
        onDone={() => {
          setConfirm(null);
          reload();
        }}
      />

      <section
        className={cn("flex min-h-0 min-w-0 max-w-180 flex-1 flex-col gap-3 rounded-lg", dragging && "outline-2 outline-offset-4 outline-primary outline-dashed")}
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
        {folded && <FoldedConversations {...list} />}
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
          data-guide={t("guide.assistant.chat")}
          data-guide-title={t("assistant.tabs.chat")}
          onScroll={({ currentTarget: box }) => {
            atEnd.current = box.scrollHeight - box.scrollTop - box.clientHeight < AT_END_PX;
          }}
        >
          {deletedOnPhone && (
            <p className="flex items-start gap-2 rounded-lg border bg-muted/60 p-3 text-sm" role="status">
              <InfoIcon className="mt-0.5 size-4 shrink-0 text-primary" aria-hidden />
              {t("mobile.readOnly.deleted")}
            </p>
          )}
          {chat.items.map((item) => (
            <ChatLine key={item.id} item={item} actions={actions} />
          ))}
          {empty && !running && text === "" && voice.state.kind === "none" && suggestions.length > 0 && (
            <Suggestions
              sentences={suggestions}
              onPick={(sentence) => {
                setText(sentence);
                boxRef.current?.focus();
              }}
            />
          )}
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
            <Button onClick={() => start(text)} disabled={access.blocked}>
              {t("assistant.startNew")}
            </Button>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {offline && (
              <p className="flex items-center gap-2 text-sm text-muted-foreground">
                <CloudOffIcon className="size-4 shrink-0" aria-hidden />
                {t(voiceOnly ? "demo.voiceOnly" : "assistant.offline")}
              </p>
            )}
            {voice.state.kind !== "none" ? (
              <VoicePanel voice={voice} hearing={hearing} disabled={running || voiceLocked} sends={!locked} onTranscribe={(clip) => void hear(clip)} stop={stop} />
            ) : (
              <>
                {heard && !running && (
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
                  data-guide={t("guide.assistant.text")} data-guide-title={t("guide.titles.messageBox")}
                  aria-describedby={locked && access.line ? ACCESS_LINE_ID : undefined}
                  maxLength={MAX_MESSAGE_CHARS}
                  rows={3}
                  className="max-h-[min(10rem,25svh)]"
                  disabled={voiceLocked}
                />
                <div className="flex gap-2">
                  <Button onClick={() => void send()} disabled={!sendable}>
                    {t("assistant.send")}
                  </Button>
                  {recordable && <RecordButton voice={voice} disabled={running || voiceLocked} />}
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

/** Sentences for the message box; the colleague corrects and sends them. */
function Suggestions({ sentences, onPick }: { sentences: string[]; onPick: (sentence: string) => void }) {
  const { t } = useTranslation();
  return (
    <div className="mt-auto flex flex-col items-start gap-2">
      <p className="text-sm text-muted-foreground">{t("assistant.suggestions")}</p>
      {sentences.map((sentence) => (
        <Button key={sentence} variant="outline" className="h-auto max-w-full py-2 text-start whitespace-normal" onClick={() => onPick(sentence)}>
          <SparklesIcon className="text-primary" aria-hidden />
          {sentence}
        </Button>
      ))}
    </div>
  );
}

function ChatLine({ item, actions }: { item: ChatItem; actions: CardActions | null }) {
  const { t } = useTranslation();
  const dt = t as unknown as DynamicT;
  switch (item.kind) {
    case "user":
      return (
        <div className="ms-auto flex max-w-[85%] flex-col gap-1 rounded-lg bg-muted px-3 py-2 text-sm">
          {item.photos.length > 0 ? <SentPhotos photos={item.photos} /> : item.images > 0 && <PhotoCount count={item.images} />}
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
      return <ActionCard card={item.card} callId={item.callId} actions={actions} />;
  }
}

/** The number of photos: all that the history keeps of the photos of a message (FR-13). */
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

function ActionCard({ card, callId, actions }: { card: AssistantCard; callId: string; actions: CardActions | null }) {
  const { t } = useTranslation();
  const dt = t as unknown as DynamicT;
  const formatDate = useFormatDate();
  const waits = card.type === "confirm" || (card.type === "chooser" && card.noneToken !== null);
  const busy = !actions || actions.busy || actions.blocked;

  const frame = (tone: "pending" | "danger" | "done" | "plain", children: ReactNode) => (
    <CardFrame tone={tone} waits={waits}>
      {children}
    </CardFrame>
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
    case "chooser": {
      const { noneToken } = card;
      return frame(
        noneToken === null ? "plain" : "pending",
        <>
          <p className="font-medium">
            {card.asks === "whichPatient" ? t("assistant.cards.chooser.title") : t(`assistant.cards.chooser.${card.asks}`)}
          </p>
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
              {actions && noneToken !== null && (
                <Button size="sm" variant="outline" disabled={busy} onClick={() => void actions.decide(row.token, true)}>
                  {row.booking
                    ? t("assistant.cards.chooser.book")
                    : card.asks === "meantDoctor"
                      ? t("assistant.cards.chooser.chooseDoctor")
                      : t("assistant.cards.chooser.choose")}
                </Button>
              )}
            </div>
          ))}
          {noneToken !== null &&
            (actions ? (
              <Button size="sm" variant="ghost" className="self-start" disabled={busy} onClick={() => void actions.decide(noneToken, true)}>
                {t("assistant.cards.chooser.none")}
              </Button>
            ) : (
              <OnPhone />
            ))}
        </>,
      );
    }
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
            <Undo
              until={card.undoUntil}
              busy={actions.busy}
              over={t("assistant.cards.undoExpired")}
              onUndo={() => void actions.undo(card.undoToken ?? "")}
            />
          )}
          <PatientFile patientId={card.patient.id} />
        </>,
      );
    case "payment":
      return <PaymentCard card={card} callId={callId} actions={actions} />;
    case "memberForm":
      return <MemberFormCard card={card} />;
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

/** FR-30: the button for a new patient opens the existing form with the names from the colleague's own text; only its save button saves. */
function NotFound({ firstName, lastName }: { firstName: string; lastName: string }) {
  const { t } = useTranslation();
  const session = useSession();
  const [adding, setAdding] = useState(false);
  const [saved, setSaved] = useState<SavedPatient | null>(null);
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
  const formatMoney = useFormatMoney();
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
          {row.amount !== null && <span>{formatMoney(row.amount)}</span>}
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
