import { useState } from "react";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { translateMessage } from "@/i18n/message";
import { useOnlineColleagues } from "@/lib/lan";
import { useConversations } from "@/lib/lan-chat";
import { cn } from "@/lib/utils";
import { useFoldedList } from "@/components/assistant-conversations";
import { LanChat } from "@/components/lan-chat";
import { chatPartners, LanChatList } from "@/components/lan-chat-list";
import { Alert, AlertDescription } from "@/components/ui/alert";

/**
 * /messages: the user's conversations with colleagues and who is online on the clinic's local network (green, or
 * orange while their screen is locked), beside the open conversation; on a narrow page, one or the other.
 */
export function MessagesPage() {
  const { t } = useTranslation();
  const online = useOnlineColleagues();
  const { conversations, error } = useConversations();
  const [pageRef, folded] = useFoldedList();
  const [current, setCurrent] = useState<string>();
  const partners = chatPartners(conversations ?? [], online.colleagues ?? []);
  const partner = partners.find(({ userId }) => userId === current);
  const loading = (!conversations && !error) || (!online.colleagues && !online.error);
  const failure = online.error ?? error;

  return (
    <div ref={pageRef} className="flex w-full max-w-5xl flex-col gap-3" data-page-align="fill">
      <div>
        <h1 className="text-lg font-semibold">{t("messages.title")}</h1>
        <p className="text-sm text-muted-foreground">{t("messages.description")}</p>
      </div>
      {failure && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(failure)}</AlertDescription>
        </Alert>
      )}
      {loading ? (
        <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
          <LoaderCircleIcon className="size-4 animate-spin" />
          {t("patients.loading")}
        </p>
      ) : partners.length === 0 ? (
        <div
          className="flex flex-col gap-1 py-2 text-sm text-muted-foreground"
          data-guide={t("guide.messages.list")}
          data-guide-title={t("messages.list")}
        >
          <p>{t("messages.empty")}</p>
          <p>{t("messages.emptyHint")}</p>
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 gap-4">
          {!(folded && partner) && (
            <div className={cn("flex min-h-0 flex-col", folded ? "flex-1" : "w-64 shrink-0")}>
              <LanChatList partners={partners} current={current} onOpen={setCurrent} />
            </div>
          )}
          {partner ? (
            <LanChat key={partner.userId} partner={partner} onBack={folded ? () => setCurrent(undefined) : undefined} />
          ) : (
            !folded && <p className="m-auto text-sm text-muted-foreground">{t("messages.choose")}</p>
          )}
        </div>
      )}
    </div>
  );
}
