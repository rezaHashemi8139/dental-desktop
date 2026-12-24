import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link } from "@tanstack/react-router";
import { SmartphoneIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import type { RustMessage } from "@/i18n/message";
import type { AssistantCard, PatientView } from "@/lib/assistant-chat";
import type { PaymentMethod } from "@/lib/payments";
import { cn } from "@/lib/utils";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";

/** What the assistant's cards share (src/pages/assistant-page.tsx, assistant-payment-card.tsx, assistant-member-card.tsx). */

export const TIME: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
const MINUTE_MS = 60_000;

export interface CardActions {
  decide: (token: string, confirm: boolean) => Promise<void>;
  undo: (token: string) => Promise<void>;
  /** «بررسی دوباره»: syncs and checks a card again. */
  recheck: (token: string) => Promise<void>;
  /** Sends a chosen date or time as the colleague's next message. */
  say: (words: string) => Promise<void>;
  /** «ثبت دریافتی». Resolves to why nothing was saved; the card shows it, since it can be clicked again. */
  pay: (token: string, click: { method: PaymentMethod | null; advance: boolean }) => Promise<RustMessage | null>;
  /** «تغییر در فرم». */
  payInForm: (token: string, method: PaymentMethod | null) => Promise<void>;
  /** Shows what was done in a form in place of the card that opened it. */
  replace: (callId: string, card: AssistantCard) => void;
  busy: boolean;
  /** The assistant is off or may be: only what sends nothing to the AI can be done (AC-133). */
  blocked: boolean;
}

interface CardFrameProps {
  tone: "pending" | "danger" | "done" | "plain";
  /** A new card that waits for a click. */
  waits: boolean;
  className?: string;
  children: ReactNode;
}

export function CardFrame({ tone, waits, className, children }: CardFrameProps) {
  const ref = useRef<HTMLDivElement>(null);
  // Q-2: a new card that waits takes the focus itself, never its confirm button. It does not
  // scroll: the messages follow it, unless the user scrolled up.
  useEffect(() => {
    if (waits) ref.current?.focus({ preventScroll: true });
  }, [waits]);
  return (
    <Card
      ref={ref}
      tabIndex={-1}
      data-waits={waits || undefined}
      className={cn(
        "outline-none focus-visible:ring-2",
        tone === "pending" && "ring-1 ring-primary",
        tone === "danger" && "ring-1 ring-destructive",
        tone === "done" && "ring-1 ring-emerald-500",
        className,
      )}
    >
      <CardContent className="flex flex-col gap-2 text-sm">{children}</CardContent>
    </Card>
  );
}

interface TitledCardProps {
  tone: "pending" | "done" | "plain";
  icon: ReactNode;
  title: string;
  children: ReactNode;
}

/** A payment or colleague card. Every step takes the focus when it appears, so the click that led to it does not lose it. */
export function TitledCard({ tone, icon, title, children }: TitledCardProps) {
  return (
    <CardFrame tone={tone} waits className="@container max-w-130">
      <p className="flex items-center gap-2 text-[15px] font-semibold [&>svg]:size-4.5 [&>svg]:shrink-0">
        {icon}
        {title}
      </p>
      {children}
    </CardFrame>
  );
}

/** In place of a card's buttons while the phone has the conversation open (mobile FR-29d). */
export function OnPhone() {
  const { t } = useTranslation();
  return (
    <p className="flex items-center gap-2 text-muted-foreground">
      <SmartphoneIcon className="size-4 shrink-0" aria-hidden />
      {t("mobile.readOnly.card")}
    </p>
  );
}

export function Patient({ patient }: { patient: PatientView }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const details = [
    patient.fatherName && t("assistant.cards.patient.father", { name: patient.fatherName }),
    patient.fileNumber !== null && t("assistant.cards.patient.fileNumber", { number: patient.fileNumber }),
    patient.maskedPhone && t("assistant.cards.patient.phone", { phone: patient.maskedPhone }),
    patient.nextAppointment !== null &&
      t("assistant.cards.patient.next", { when: formatDate(patient.nextAppointment, { dateStyle: "medium", ...TIME }) }),
  ].filter(Boolean);
  return (
    <div>
      <p className="font-medium">{`${patient.firstName} ${patient.lastName}`}</p>
      {details.length > 0 && <p className="text-muted-foreground">{details.join(" · ")}</p>}
    </div>
  );
}

/** «پرونده‌ی بیمار»: the patient's page, for colleagues who may open it. */
export function PatientFile({ patientId }: { patientId: string }) {
  const { t } = useTranslation();
  const session = useSession();
  if (!can(session, "patients.view")) return null;
  return (
    <Button asChild variant="link" size="sm" className="self-start px-0">
      <Link to="/patients/$patientId" params={{ patientId }}>
        {t("assistant.cards.openFile")}
      </Link>
    </Button>
  );
}

/** Repaints once a minute until `until` (unix milliseconds), then stops. */
function useMinuteClock(until: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (now >= until) return;
    const timer = setTimeout(() => setNow(Date.now()), Math.min(MINUTE_MS, until - now));
    return () => clearTimeout(timer);
  }, [until, now]);
  return now;
}

/** «برگرداندن» with its deadline; at the deadline the button goes and `over` says how to correct it (Rust refuses later undos). */
export function Undo({ until, busy, over, onUndo }: { until: number; busy: boolean; over: string; onUndo: () => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const now = useMinuteClock(until);
  if (now >= until) return <p className="text-muted-foreground">{over}</p>;
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button size="sm" variant="outline" disabled={busy} onClick={onUndo}>
        {t("assistant.cards.undo")}
      </Button>
      <span className="text-muted-foreground">
        {t("assistant.cards.undoUntil", { time: formatDate(until, TIME), minutes: Math.ceil((until - now) / MINUTE_MS) })}
      </span>
    </div>
  );
}
