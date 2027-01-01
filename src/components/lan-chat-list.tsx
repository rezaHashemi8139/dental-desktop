import { FileIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";
import type { Colleague } from "@/lib/lan";
import type { Conversation } from "@/lib/lan-chat";
import { cn } from "@/lib/utils";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";

type Presence = "online" | "locked" | "offline";

/** A colleague to talk to: online now, or with an earlier conversation. */
export interface ChatPartner {
  userId: string;
  fullName: string;
  presence: Presence;
  conversation?: Conversation;
}

/** The colleagues with a conversation, the latest first, then the others who are online. */
export function chatPartners(conversations: Conversation[], colleagues: Colleague[]): ChatPartner[] {
  const online = new Map(colleagues.map((colleague) => [colleague.userId, colleague]));
  const presence = (colleague: Colleague | undefined): Presence => (colleague ? (colleague.locked ? "locked" : "online") : "offline");
  const known = conversations.map((conversation) => {
    const colleague = online.get(conversation.userId);
    online.delete(conversation.userId);
    const { userId, fullName } = colleague ?? conversation;
    return { userId, fullName, presence: presence(colleague), conversation };
  });
  return [...known, ...[...online.values()].map((colleague) => ({ ...colleague, presence: presence(colleague) }))];
}

const PRESENCE_COLORS: Record<Presence, string> = {
  online: "bg-emerald-500",
  locked: "bg-orange-500",
  offline: "bg-muted-foreground/40",
};

export function PresenceDot({ presence }: { presence: Presence }) {
  return <span aria-hidden className={cn("size-2.5 shrink-0 rounded-full", PRESENCE_COLORS[presence])} />;
}

interface LanChatListProps {
  partners: ChatPartner[];
  current: string | undefined;
  onOpen: (userId: string) => void;
}

/** The user's conversations and the colleagues online now. */
export function LanChatList({ partners, current, onOpen }: LanChatListProps) {
  const { t } = useTranslation();
  return (
    // The margin and padding leave room for the focus ring, which scrolling areas cut off.
    <ul
      aria-label={t("messages.list")}
      className="-m-1 flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto p-1"
      data-guide={t("guide.messages.list")}
    >
      {partners.map((partner) => (
        <li key={partner.userId}>
          <Button
            variant={partner.userId === current ? "secondary" : "ghost"}
            aria-current={partner.userId === current || undefined}
            className="h-auto w-full justify-start py-2 text-start"
            onClick={() => onOpen(partner.userId)}
          >
            <PresenceDot presence={partner.presence} />
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="truncate">{partner.fullName}</span>
              <span className="truncate text-xs font-normal text-muted-foreground">
                {partner.conversation ? <Preview conversation={partner.conversation} /> : t(`messages.status.${partner.presence}`)}
              </span>
            </span>
            {partner.userId !== current && <UnreadBadge count={partner.conversation?.unread ?? 0} />}
          </Button>
        </li>
      ))}
    </ul>
  );
}

function Preview({ conversation }: { conversation: Conversation }) {
  const { t } = useTranslation();
  return (
    <>
      {conversation.outgoing && `${t("messages.you")} `}
      {conversation.isFile && <FileIcon className="me-1 inline size-3" aria-hidden />}
      <bdi>{conversation.preview}</bdi>
    </>
  );
}

/** How many messages are unread; nothing for none. */
export function UnreadBadge({ count, className }: { count: number; className?: string }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  if (count === 0) return null;
  const number = new Intl.NumberFormat(language.code).format(count);
  return (
    <Badge className={className}>
      <span aria-hidden>{number}</span>
      <span className="sr-only">{t("messages.unread", { number })}</span>
    </Badge>
  );
}
