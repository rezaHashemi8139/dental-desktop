import { useEffect, useMemo, useState } from "react";
import { LockIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useLanguage } from "@/i18n/use-language";

const SECONDS_PER_MINUTE = 60;
const SECONDS_PER_HOUR = 60 * SECONDS_PER_MINUTE;
const TICK_MS = 250;

function secondsUntil(endsAt: number): number {
  return Math.max(0, Math.ceil((endsAt - performance.now()) / 1000));
}

/**
 * Takes over the whole window while logging in is locked after too many wrong
 * passwords (src/lib/login-lockout.ts): nothing but the time left until it opens.
 */
export function LoginLockoutScreen({ endsAt }: { endsAt: number }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const [secondsLeft, setSecondsLeft] = useState(() => secondsUntil(endsAt));

  useEffect(() => {
    setSecondsLeft(secondsUntil(endsAt));
    const timer = window.setInterval(() => setSecondsLeft(secondsUntil(endsAt)), TICK_MS);
    return () => window.clearInterval(timer);
  }, [endsAt]);

  const twoDigits = useMemo(
    () => new Intl.NumberFormat(language.code, { minimumIntegerDigits: 2, useGrouping: false }),
    [language.code],
  );
  const hours = Math.floor(secondsLeft / SECONDS_PER_HOUR);
  const parts = [Math.floor((secondsLeft % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE), secondsLeft % SECONDS_PER_MINUTE];
  const shown = (hours > 0 ? [hours, ...parts] : parts).map((part) => twoDigits.format(part)).join(":");

  return (
    <div role="timer" aria-label={t("auth.lockoutTimer")} className="flex h-svh flex-col items-center justify-center gap-6">
      <LockIcon className="size-12 text-muted-foreground" aria-hidden />
      <span dir="ltr" className="text-7xl font-semibold tabular-nums">
        {shown}
      </span>
    </div>
  );
}
