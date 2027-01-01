import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { HistoryIcon, LoaderCircleIcon, PlusIcon, SmartphoneIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { ConversationItem } from "@/lib/assistant";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";

/** Below this width of the page (pixels) the list folds behind a button, so the conversation keeps its width. */
const LIST_BESIDE_PX = 760;

/** Whether the list is folded: a callback ref for the page's element and the answer, measured before the first paint. */
export function useFoldedList() {
  const [element, setElement] = useState<HTMLElement | null>(null);
  const [folded, setFolded] = useState(false);
  useLayoutEffect(() => {
    if (!element) return;
    const update = () => setFolded(element.clientWidth < LIST_BESIDE_PX);
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, [element]);
  return [setElement, folded] as const;
}

export interface ConversationListProps {
  /** Null while they are read the first time. */
  conversations: ConversationItem[] | null;
  /** Whether there are older ones, read once the end of the list comes into sight. */
  older: boolean;
  onOlder: () => void;
  current: string | null;
  /** The conversation the phone has open: it cannot be deleted. */
  attached: string | null;
  running: boolean;
  /** A new conversation cannot be started. */
  blocked: boolean;
  onStart: () => void;
  onOpen: (conversation: string) => void;
  onDelete: (conversation: ConversationItem) => void;
}

/** The colleague's own conversations, newest first. */
export function ConversationList(props: ConversationListProps) {
  const { conversations, older, onOlder, current, attached, running } = props;
  const { t } = useTranslation();
  const endRef = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (!endRef.current) return;
    const observer = new IntersectionObserver(([end]) => {
      if (end.isIntersecting) onOlder();
    });
    observer.observe(endRef.current);
    return () => observer.disconnect();
  }, [conversations, onOlder]);

  return (
    <>
      <Button variant="outline" onClick={props.onStart} disabled={running || props.blocked} data-guide={t("guide.assistant.new")}>
        <PlusIcon />
        {t("assistant.newConversation")}
      </Button>
      {conversations === null ? (
        <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground" />
      ) : conversations.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t("assistant.noConversations")}</p>
      ) : (
        // The margin and padding leave room for the focus ring, which scrolling areas cut off.
        <ul
          className="-m-1 flex min-h-0 flex-col gap-1 overflow-y-auto p-1"
          data-guide={t("guide.assistant.conversations")}
          data-guide-title={t("assistant.conversations")}
        >
          {conversations.map((c) => (
            <li key={c.id} className="flex items-center gap-1">
              <Button
                variant={c.id === current ? "secondary" : "ghost"}
                className="min-w-0 flex-1 justify-start truncate"
                disabled={running}
                onClick={() => props.onOpen(c.id)}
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
                onClick={() => props.onDelete(c)}
              >
                <Trash2Icon />
              </Button>
            </li>
          ))}
          {older && <li ref={endRef} className="h-px shrink-0" aria-hidden />}
        </ul>
      )}
    </>
  );
}

/** The conversation's header while the list is folded: the list as a sheet over the start side, and the title. */
export function FoldedConversations(props: ConversationListProps) {
  const { conversations, current, running, blocked, onStart, onOpen } = props;
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const shown = conversations?.find((c) => c.id === current);
  const closeAnd = (action: () => void) => () => {
    setOpen(false);
    action();
  };
  return (
    <div className="flex items-center gap-2">
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogTrigger asChild>
          <Button variant="outline" size="sm" data-guide={t("guide.assistant.conversations")}>
            <HistoryIcon />
            {t("assistant.conversations")}
          </Button>
        </DialogTrigger>
        <DialogContent className="inset-y-0 start-0 flex w-75 max-w-[88%] translate-x-0 translate-y-0 flex-col rounded-none data-open:zoom-in-100 data-closed:zoom-out-100 rtl:translate-x-0">
          <DialogHeader>
            <DialogTitle>{t("assistant.conversations")}</DialogTitle>
            <DialogDescription className="sr-only">{t("assistant.title")}</DialogDescription>
          </DialogHeader>
          <ConversationList {...props} onStart={closeAnd(onStart)} onOpen={(id) => closeAnd(() => onOpen(id))()} />
        </DialogContent>
      </Dialog>
      <p className="min-w-0 flex-1 truncate text-sm font-medium">{shown && (shown.title || t("assistant.untitled"))}</p>
      <Button variant="outline" size="sm" onClick={onStart} disabled={running || blocked} data-guide={t("guide.assistant.new")}>
        <PlusIcon />
        {t("assistant.newConversation")}
      </Button>
    </div>
  );
}
