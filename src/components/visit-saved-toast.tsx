import { useEffect, useState, useSyncExternalStore } from "react";
import { Link } from "@tanstack/react-router";
import { CircleCheckIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { clearVisitSaved, getVisitSaved, subscribeVisitSaved } from "@/lib/visit-saved";
import { Button } from "@/components/ui/button";

/** How long the toast stays unless hovered or focused, in milliseconds. */
const TOAST_DURATION = 8_000;

/**
 * In the app, never a system notification: what the close-visit page saved, with a link to the patient's
 * record, until closed or for a few seconds while not hovered or focused. The notice is dropped when the
 * session locks, ends or changes user (src/auth/store.ts).
 */
export function VisitSavedToast() {
  const { t } = useTranslation();
  const shown = useSyncExternalStore(subscribeVisitSaved, getVisitSaved);
  const [held, setHeld] = useState(false);

  useEffect(() => {
    if (!shown || held) return;
    const timer = setTimeout(clearVisitSaved, TOAST_DURATION);
    return () => clearTimeout(timer);
  }, [shown, held]);

  if (!shown) return null;
  const close = clearVisitSaved;
  return (
    <div className="pointer-events-none fixed inset-x-0 top-14 z-50 flex justify-center px-4">
      <div
        role="status"
        onMouseEnter={() => setHeld(true)}
        onMouseLeave={() => setHeld(false)}
        onFocus={() => setHeld(true)}
        onBlur={() => setHeld(false)}
        className="pointer-events-auto flex w-full max-w-md gap-3 rounded-lg border bg-popover px-4 py-3 text-sm text-popover-foreground shadow-lg animate-in fade-in slide-in-from-top-2"
      >
        <CircleCheckIcon className="mt-0.5 size-4 shrink-0 text-emerald-600 dark:text-emerald-400" />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <p className="font-medium [overflow-wrap:anywhere]">{t("visitCloseout.saved.title", { name: shown.patientName })}</p>
          <ul className="flex flex-col gap-0.5 opacity-90">
            {shown.lines.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
          <Link
            to="/patients/$patientId"
            params={{ patientId: shown.patientId }}
            onClick={close}
            className="self-start text-primary underline-offset-4 hover:underline"
          >
            {t("visitCloseout.saved.openRecord")}
          </Link>
        </div>
        <Button variant="ghost" size="icon-xs" aria-label={t("visitCloseout.saved.close")} onClick={close}>
          <XIcon />
        </Button>
      </div>
    </div>
  );
}
