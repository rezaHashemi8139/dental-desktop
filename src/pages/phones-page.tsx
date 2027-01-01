import { useState } from "react";
import { LoaderCircleIcon, SmartphoneIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { translateMessage } from "@/i18n/message";
import { removePhone, type Phone } from "@/lib/mobile";
import { usePhoneName, usePhones } from "@/lib/use-phones";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

/** /phones: the phones the user connected to their account on this computer, to see and to remove. */
export function PhonesPage() {
  const { t } = useTranslation();
  const phoneName = usePhoneName();
  const { phones, error } = usePhones();
  const [request, setRequest] = useState<ConfirmRequest | null>(null);
  const close = () => setRequest(null);

  return (
    <Card className="w-full max-w-3xl">
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <SmartphoneIcon className="size-5 text-muted-foreground" />
          {t("mobile.phones.title")}
        </CardTitle>
        <CardDescription>{t("mobile.phones.description")}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {!phones && !error && (
          <p className="flex items-center gap-2 text-sm text-muted-foreground">
            <LoaderCircleIcon className="size-4 animate-spin" />
            {t("mobile.phones.loading")}
          </p>
        )}
        {phones?.length === 0 && (
          <p className="text-sm text-muted-foreground" data-guide={t("guide.phones.list")} data-guide-title={t("mobile.phones.title")}>
            {t("mobile.phones.empty")}
          </p>
        )}
        {!!phones?.length && (
          <ul className="divide-y rounded-md border" data-guide={t("guide.phones.list")} data-guide-title={t("mobile.phones.title")}>
            {phones.map((phone) => (
              <PhoneRow
                key={phone.id}
                phone={phone}
                onRemove={() =>
                  setRequest({
                    title: t("mobile.phones.removeTitle", { phone: phoneName(phone) }),
                    description: t("mobile.phones.removeDescription"),
                    confirm: t("mobile.phones.remove"),
                    action: () => removePhone(phone.id),
                  })
                }
              />
            ))}
          </ul>
        )}
      </CardContent>
      <ConfirmDialog request={request} onClose={close} onDone={close} />
    </Card>
  );
}

function PhoneRow({ phone, onRemove }: { phone: Phone; onRemove: () => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const phoneName = usePhoneName();
  const time = (at: number) => formatDate(at, { dateStyle: "medium", timeStyle: "short" });

  return (
    <li className="flex items-center gap-3 p-3">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium wrap-anywhere">{phoneName(phone)}</span>
          {phone.name && phone.model && (
            <span dir="ltr" className="text-sm wrap-anywhere text-muted-foreground">
              {phone.model}
            </span>
          )}
          {phone.connection && (
            <Badge variant={phone.connection === "online" ? "default" : "secondary"}>
              {t(`mobile.phones.${phone.connection}`)}
            </Badge>
          )}
        </div>
        <p className="flex flex-wrap gap-x-4 text-sm text-muted-foreground">
          <span>{t("mobile.phones.first", { time: time(phone.firstConnectedAt) })}</span>
          <span>{t("mobile.phones.last", { time: time(phone.lastConnectedAt) })}</span>
        </p>
      </div>
      <Button variant="ghost" size="sm" className="text-destructive" onClick={onRemove} data-guide={t("guide.phones.remove")}>
        <Trash2Icon data-icon="inline-start" />
        {t("mobile.phones.remove")}
      </Button>
    </li>
  );
}
