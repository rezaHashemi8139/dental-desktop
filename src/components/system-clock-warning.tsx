import { useState } from "react";
import { ClockAlertIcon, ClockCheckIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fixSystemClock, isSystemClockWrong, useClock } from "@/lib/network-clock";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

/** Warns, with both times, while the system clock is wrong, and sets it right for whoever may administer this computer. */
export function SystemClockWarning() {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const clock = useClock();
  const [fixing, setFixing] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  if (!isSystemClockWrong(clock)) return null;

  const format = (time: number) => formatDate(time, { dateStyle: "medium", timeStyle: "short" });

  async function fix() {
    setError(null);
    setFixing(true);
    try {
      await fixSystemClock();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setFixing(false);
    }
  }

  return (
    <Alert variant="warning">
      <ClockAlertIcon />
      <AlertTitle>{t("clock.wrong.title")}</AlertTitle>
      <AlertDescription className="flex flex-col items-start gap-2">
        {t("clock.wrong.description", { system: format(clock.systemNow), actual: format(clock.now) })}
        <Button size="sm" variant="outline" onClick={fix} disabled={fixing}>
          {fixing ? <LoaderCircleIcon className="animate-spin" /> : <ClockCheckIcon data-icon="inline-start" />}
          {t(fixing ? "clock.fix.waiting" : "clock.fix.button")}
        </Button>
        {error && <span className="text-destructive">{translateMessage(error)}</span>}
      </AlertDescription>
    </Alert>
  );
}
