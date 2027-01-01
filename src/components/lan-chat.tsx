import { useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { open as openFile, save } from "@tauri-apps/plugin-dialog";
import { ArrowRightIcon, FileIcon, FolderOpenIcon, LoaderCircleIcon, PaperclipIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import {
  deleteConversation,
  saveFile,
  sendFile,
  sendText,
  showFile,
  stopFile,
  useChatFiles,
  useMessages,
  type ChatFile,
  type ChatMessage,
} from "@/lib/lan-chat";
import { useFormatSize } from "@/lib/use-format-size";
import { cn } from "@/lib/utils";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { PresenceDot, type ChatPartner } from "@/components/lan-chat-list";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";

/** The same limit as MAX_TEXT_CHARS in src-tauri/src/lan_chat.rs. */
const MAX_TEXT_CHARS = 4000;
/** This close to the end (pixels), the messages follow the newest one. */
const AT_END_PX = 40;

/** The conversation with one colleague: header, messages, and the box to write in. `onBack` leads to the folded list. */
export function LanChat({ partner, onBack }: { partner: ChatPartner; onBack?: () => void }) {
  const { t } = useTranslation();
  const { page, error, showOlder } = useMessages(partner.userId);
  const files = useChatFiles();
  const [request, setRequest] = useState<ConfirmRequest | null>(null);
  const closeRequest = () => setRequest(null);

  const boxRef = useRef<HTMLDivElement>(null);
  const atEnd = useRef(true);
  /** How far from the end the user was when they asked for older messages. */
  const fromEnd = useRef<number | null>(null);
  useLayoutEffect(() => {
    const box = boxRef.current;
    if (!box) return;
    if (fromEnd.current !== null) {
      box.scrollTop = box.scrollHeight - fromEnd.current;
      fromEnd.current = null;
    } else if (atEnd.current) {
      box.scrollTop = box.scrollHeight;
    }
  }, [page, files]);

  return (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col gap-3" aria-label={partner.fullName}>
      <header className="flex items-center gap-2">
        {onBack && (
          <Button size="icon" variant="ghost" aria-label={t("messages.back")} title={t("messages.back")} onClick={onBack}>
            <ArrowRightIcon className="ltr:rotate-180" />
          </Button>
        )}
        <PresenceDot presence={partner.presence} />
        <h2 className="min-w-0 truncate font-medium">{partner.fullName}</h2>
        <span className="text-xs text-muted-foreground">{t(`messages.status.${partner.presence}`)}</span>
        {!!page?.messages.length && (
          <Button
            size="icon"
            variant="ghost"
            className="ms-auto"
            aria-label={t("messages.delete")}
            title={t("messages.delete")}
            data-guide={t("guide.messages.delete")}
            onClick={() =>
              setRequest({
                title: t("messages.deleteDialog.title", { name: partner.fullName }),
                description: t("messages.deleteDialog.description"),
                confirm: t("messages.delete"),
                action: () => deleteConversation(partner.userId),
              })
            }
          >
            <Trash2Icon />
          </Button>
        )}
      </header>
      <div
        ref={boxRef}
        className="flex min-h-20 flex-1 flex-col gap-2 overflow-y-auto rounded-lg border bg-background p-3 *:shrink-0"
        aria-live="polite"
        data-guide={t("guide.messages.chat")}
        data-guide-title={t("messages.title")}
        onScroll={({ currentTarget: box }) => {
          atEnd.current = box.scrollHeight - box.scrollTop - box.clientHeight < AT_END_PX;
        }}
      >
        {page?.older && (
          <Button
            size="sm"
            variant="ghost"
            className="self-center"
            onClick={() => {
              const box = boxRef.current;
              if (box) fromEnd.current = box.scrollHeight - box.scrollTop;
              showOlder();
            }}
          >
            {t("messages.older")}
          </Button>
        )}
        {page?.messages.length === 0 && <p className="m-auto text-sm text-muted-foreground">{t("messages.noMessages")}</p>}
        {page?.messages.map((message) => (
          <MessageBubble key={message.id} message={message} transfer={files[message.id]} />
        ))}
      </div>
      {error && <ErrorAlert error={error} />}
      <MessageBox partner={partner} />
      <ConfirmDialog request={request} onClose={closeRequest} onDone={closeRequest} />
    </section>
  );
}

function ErrorAlert({ error }: { error: RustMessage }) {
  return (
    <Alert variant="destructive">
      <AlertDescription>{translateMessage(error)}</AlertDescription>
    </Alert>
  );
}

function MessageBox({ partner }: { partner: ChatPartner }) {
  const { t } = useTranslation();
  const session = useSession();
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const online = partner.presence !== "offline";

  async function run(send: () => Promise<void>) {
    setSending(true);
    setError(null);
    try {
      await send();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setSending(false);
    }
  }

  function submit() {
    if (!online || sending || !text.trim()) return;
    void run(async () => {
      await sendText(partner.userId, text);
      setText("");
    });
  }

  function chooseFile() {
    void run(async () => {
      const path = await openFile({ title: t("messages.sendFile"), multiple: false, directory: false });
      if (path) await sendFile(partner.userId, path);
    });
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      submit();
    }
  }

  return (
    <div className="flex flex-col gap-2">
      {error && <ErrorAlert error={error} />}
      {!online && <p className="text-sm text-muted-foreground">{t("messages.offlineHint", { name: partner.fullName })}</p>}
      <Textarea
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={onKeyDown}
        placeholder={t("messages.placeholder")}
        aria-label={t("messages.placeholder")}
        data-guide={t("guide.messages.text")}
        data-guide-title={t("guide.titles.messageBox")}
        maxLength={MAX_TEXT_CHARS}
        rows={2}
        // The placeholder keeps the direction of the app.
        dir={text ? "auto" : undefined}
        readOnly={sending}
        className="max-h-[min(10rem,25svh)]"
      />
      <div className="flex gap-2">
        <Button onClick={submit} disabled={!online || sending || !text.trim()}>
          {sending && <LoaderCircleIcon className="animate-spin" />}
          {t("messages.send")}
        </Button>
        {can(session, "messages.files") && (
          <Button variant="outline" onClick={chooseFile} disabled={!online || sending} data-guide={t("guide.messages.file")}>
            <PaperclipIcon />
            {t("messages.sendFile")}
          </Button>
        )}
      </div>
    </div>
  );
}

function MessageBubble({ message, transfer }: { message: ChatMessage; transfer?: ChatFile }) {
  const formatDate = useFormatDate();
  return (
    <div className={cn("flex max-w-[85%] flex-col gap-1 rounded-lg px-3 py-2 text-sm", message.outgoing ? "ms-auto bg-primary/10" : "me-auto bg-muted")}>
      {message.file ? (
        <MessageFile id={message.id} file={message.file} outgoing={message.outgoing} transfer={transfer} />
      ) : (
        <p dir="auto" className="whitespace-pre-wrap wrap-anywhere">
          {message.text}
        </p>
      )}
      <time className="text-xs text-muted-foreground" dateTime={new Date(message.at).toISOString()}>
        {formatDate(message.at, { dateStyle: "medium", timeStyle: "short" })}
      </time>
    </div>
  );
}

interface MessageFileProps {
  id: string;
  file: NonNullable<ChatMessage["file"]>;
  outgoing: boolean;
  transfer?: ChatFile;
}

/** A file: saved where the receiver chooses, then shown in its folder. */
function MessageFile({ id, file, outgoing, transfer }: MessageFileProps) {
  const { t } = useTranslation();
  const formatSize = useFormatSize();
  const [error, setError] = useState<RustMessage | null>(null);
  const moving = transfer?.state === "moving";
  const here = file.here || transfer?.state === "saved";
  const failure = error ?? (transfer?.state === "failed" ? transfer.message : null);

  async function run(action: () => Promise<void>) {
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  async function choose() {
    const path = await save({ title: t("mobile.files.save"), defaultPath: file.name });
    if (path) await saveFile(id, path);
  }

  return (
    <div className="flex flex-col items-start gap-1.5">
      <p className="flex items-start gap-2">
        <FileIcon className="mt-0.5 size-4 shrink-0 text-primary" aria-hidden />
        <span className="wrap-anywhere">
          <bdi className="font-medium">{file.name}</bdi> ({formatSize(file.size)})
        </span>
      </p>
      {moving ? (
        <>
          <span className="h-1.5 w-full overflow-hidden rounded-full bg-background" aria-hidden>
            <span className="block h-full rounded-full bg-primary" style={{ width: `${(transfer.done / (transfer.size || 1)) * 100}%` }} />
          </span>
          <p className="text-xs text-muted-foreground tabular-nums">
            {t("mobile.files.progress", { done: formatSize(transfer.done), size: formatSize(transfer.size) })}
          </p>
          <Button size="sm" variant="outline" onClick={() => void run(() => stopFile(id))}>
            {t("mobile.files.cancel")}
          </Button>
        </>
      ) : here ? (
        <Button size="sm" variant="outline" onClick={() => void run(() => showFile(id))}>
          <FolderOpenIcon />
          {t("messages.showFile")}
        </Button>
      ) : (
        !outgoing && (
          <Button size="sm" onClick={() => void run(choose)}>
            {t("mobile.files.save")}
          </Button>
        )
      )}
      {failure && !moving && (
        <p role="alert" className="text-destructive">
          {translateMessage(failure)}
        </p>
      )}
    </div>
  );
}
