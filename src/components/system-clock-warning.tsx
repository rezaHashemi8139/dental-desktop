import { useState } from "react";
import { ClockAlertIcon, ClockCheckIcon, GlobeIcon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fixSystemClock, isSystemClockWrong, useClock, type Clock } from "@/lib/network-clock";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

/** Warns while the time zone or the clock of the system is wrong. */
export function SystemClockWarning() {
  const clock = useClock();
  const wrongClock = isSystemClockWrong(clock);
  if (!clock.wrongTimeZone && !wrongClock) return null;
  return (
    <div className="flex flex-col gap-2">
      {clock.wrongTimeZone && <TimeZoneWarning />}
      {wrongClock && <WrongClockWarning clock={clock} />}
    </div>
  );
}

/** Only says so: the time zone is for the people at the computer to change. */
function TimeZoneWarning() {
  const { t } = useTranslation();
  return (
    <Alert variant="warning">
      <GlobeIcon />
      <AlertTitle>{t("clock.wrongTimeZone.title")}</AlertTitle>
      <AlertDescription>
        {t("clock.wrongTimeZone.description", { timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone })}
      </AlertDescription>
    </Alert>
  );
}

/** Shows both times, and sets the clock right for whoever may administer this computer. */
function WrongClockWarning({ clock }: { clock: Clock }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const [fixing, setFixing] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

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
