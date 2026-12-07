import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { translateMessage } from "@/i18n/message";
import { useOnlineColleagues, type Colleague } from "@/lib/lan";
import { cn } from "@/lib/utils";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

/** /messages: the colleagues online on the clinic's local network, green, or orange while their screen is locked. */
export function MessagesPage() {
  const { t } = useTranslation();
  const { colleagues, error } = useOnlineColleagues();

  return (
    <Card className="w-full max-w-3xl">
      <CardHeader>
        <CardTitle>{t("messages.title")}</CardTitle>
        <CardDescription>{t("messages.description")}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {error ? (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        ) : colleagues === null ? (
          <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
            <LoaderCircleIcon className="size-4 animate-spin" />
            {t("patients.loading")}
          </p>
        ) : colleagues.length === 0 ? (
          <div className="flex flex-col gap-1 py-2 text-sm text-muted-foreground">
            <p>{t("messages.empty")}</p>
            <p>{t("messages.emptyHint")}</p>
          </div>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {colleagues.map((colleague) => (
              <ColleagueRow key={colleague.userId} colleague={colleague} />
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

function ColleagueRow({ colleague }: { colleague: Colleague }) {
  const { t } = useTranslation();
  const status = colleague.locked ? t("messages.status.locked") : t("messages.status.online");
  return (
    <li className="flex items-center gap-3 p-3 text-sm">
      <span
        aria-hidden
        className={cn("size-2.5 shrink-0 rounded-full", colleague.locked ? "bg-orange-500" : "bg-emerald-500")}
      />
      <span className="min-w-0 flex-1 truncate font-medium">{colleague.fullName}</span>
      <span className={cn("text-xs", colleague.locked ? "text-orange-600 dark:text-orange-400" : "text-muted-foreground")}>
        {status}
      </span>
    </li>
  );
}
