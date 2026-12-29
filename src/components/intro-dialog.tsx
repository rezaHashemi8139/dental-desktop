import { useEffect, useState } from "react";
import {
  CalendarClockIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  type LucideIcon,
  MicIcon,
  ShieldCheckIcon,
  SparklesIcon,
  UsersIcon,
  UserRoundIcon,
  WalletIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { setupNeeded } from "@/auth/setup";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";

/** Set once the introduction was finished or skipped on this computer. */
const STORAGE_KEY = "introSeen";

/** The steps, in order; their text is under intro.steps.<id>. At most seven. */
const STEPS = [
  { id: "welcome", icon: SparklesIcon },
  { id: "patients", icon: UserRoundIcon },
  { id: "schedule", icon: CalendarClockIcon },
  { id: "finance", icon: WalletIcon },
  { id: "team", icon: UsersIcon },
  { id: "voice", icon: MicIcon },
  { id: "offline", icon: ShieldCheckIcon },
] as const satisfies readonly { id: string; icon: LucideIcon }[];

/**
 * Introduces the app, step by step, on a computer not connected to a clinic yet
 * (a fresh install, so no local database). Shown once: finishing or skipping it
 * keeps it closed on this computer. Opened over the login screen (src/pages/auth-layout.tsx).
 */
export function IntroDialog() {
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState(false);
  const [index, setIndex] = useState(0);

  useEffect(() => {
    if (localStorage.getItem(STORAGE_KEY)) return;
    let current = true;
    setupNeeded().then(
      (needed) => current && setOpen(needed),
      (e) => console.warn("Could not check whether this computer is set up:", e),
    );
    return () => {
      current = false;
    };
  }, []);

  function close() {
    localStorage.setItem(STORAGE_KEY, "1");
    setOpen(false);
  }

  const step = STEPS[index];
  const Icon = step.icon;
  const last = index === STEPS.length - 1;
  const rtl = i18n.dir() === "rtl";
  const Previous = rtl ? ChevronRightIcon : ChevronLeftIcon;
  const Next = rtl ? ChevronLeftIcon : ChevronRightIcon;

  return (
    <Dialog open={open} onOpenChange={(next) => !next && close()}>
      <DialogContent className="sm:max-w-md" showCloseButton={false}>
        <DialogHeader className="items-center text-center">
          <div className="mb-2 flex size-16 items-center justify-center rounded-full bg-primary/10 text-primary">
            <Icon className="size-8" />
          </div>
          <DialogTitle>{t(`intro.steps.${step.id}.title`, { app: t("app.title") })}</DialogTitle>
          <DialogDescription className="leading-relaxed">{t(`intro.steps.${step.id}.description`)}</DialogDescription>
        </DialogHeader>

        <div
          className="flex justify-center gap-1.5"
          role="img"
          aria-label={t("intro.progress", { step: index + 1, total: STEPS.length })}
        >
          {STEPS.map(({ id }, i) => (
            <span
              key={id}
              className={cn("h-1.5 rounded-full transition-all", i === index ? "w-6 bg-primary" : "w-1.5 bg-muted")}
            />
          ))}
        </div>

        <DialogFooter className="sm:justify-between">
          <Button variant="ghost" onClick={close}>
            {t("intro.skip")}
          </Button>
          <div className="flex gap-2">
            {index > 0 && (
              <Button variant="outline" onClick={() => setIndex(index - 1)}>
                <Previous data-icon="inline-start" />
                {t("intro.previous")}
              </Button>
            )}
            {last ? (
              <Button onClick={close}>{t("intro.start")}</Button>
            ) : (
              <Button onClick={() => setIndex(index + 1)}>
                {t("intro.next")}
                <Next data-icon="inline-end" />
              </Button>
            )}
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
