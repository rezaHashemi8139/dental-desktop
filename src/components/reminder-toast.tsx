import { useEffect, useState } from "react";
import { BellIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSession } from "@/auth/store";
import { localIsoDate } from "@/i18n/calendar";
import { useClock } from "@/lib/network-clock";
import { listReminders, nextIsoDay, type Reminder } from "@/lib/reminders";

/** How long the toast stays, in milliseconds. */
const TOAST_DURATION = 6_000;

/**
 * At the top of the window, once per login and day: the user's reminders of today,
 * for a few seconds (or until clicked). Nothing when there are none.
 */
export function ReminderToast() {
  const { t } = useTranslation();
  const session = useSession();
  const usable = !!session && !session.locked && !session.billing;
  const today = localIsoDate(useClock().now);
  // The login and day it has been shown for: once each, again after logging in anew.
  const [shown, setShown] = useState<string | null>(null);
  const [reminders, setReminders] = useState<Reminder[]>([]);

  useEffect(() => {
    if (!session) {
      setShown(null);
      setReminders([]);
      return;
    }
    const key = `${session.userId}/${today}`;
    if (!usable || shown === key) return;
    setShown(key);
    listReminders(today, nextIsoDay(today)).then(setReminders, (e) =>
      console.warn("Could not list today's reminders:", e),
    );
  }, [session, usable, today, shown]);

  useEffect(() => {
    if (reminders.length === 0) return;
    const timer = setTimeout(() => setReminders([]), TOAST_DURATION);
    return () => clearTimeout(timer);
  }, [reminders]);

  if (!usable || reminders.length === 0) return null;
  return (
    <div className="pointer-events-none fixed inset-x-0 top-14 z-50 flex justify-center px-4">
      <div
        role="status"
        onClick={() => setReminders([])}
        className="pointer-events-auto flex w-full max-w-sm cursor-pointer gap-3 rounded-lg border bg-popover px-4 py-3 text-sm text-popover-foreground shadow-lg animate-in fade-in slide-in-from-top-2"
      >
        <BellIcon className="mt-0.5 size-4 shrink-0 text-primary" />
        <div className="min-w-0">
          <p className="font-medium">{t("reminders.today")}</p>
          <ul className="mt-0.5 flex flex-col gap-0.5 opacity-90">
            {reminders.map((reminder) => (
              <li key={reminder.id} className="wrap-break-word whitespace-pre-line">
                {reminder.text}
              </li>
            ))}
          </ul>
        </div>
      </div>
    </div>
  );
}
