import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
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

/**
 * Marks a card that is taller than the messages box with `data-tight`, which sets it closer together, and
 * with `data-stuck` while its action row (`ActionRow`) may stay in sight at the box's lower edge. It may only
 * while everything marked `data-read-first` ends above the row: no one clicks past a warning that is covered.
 * A card that fits gets neither and looks as without this. The attributes are set here, not by React, since the
 * card's full height can only be measured without them.
 */
function useShortBox(ref: RefObject<HTMLDivElement | null>, on: boolean) {
  useLayoutEffect(() => {
    const card = ref.current;
    const box = card?.parentElement;
    if (!on || !card || !box) return;
    const placeRow = () => {
      const row = card.querySelector<HTMLElement>("[data-row]");
      const edge = box.getBoundingClientRect().bottom - (row?.offsetHeight ?? 0);
      const covered = [...card.querySelectorAll("[data-read-first]")].some((part) => part.getBoundingClientRect().bottom > edge);
      card.toggleAttribute("data-stuck", card.hasAttribute("data-tight") && !!row && !covered);
    };
    const fit = () => {
      card.removeAttribute("data-tight");
      card.toggleAttribute("data-tight", card.offsetHeight > box.clientHeight);
      placeRow();
    };
    // What takes the focus never stays under the row. A mouse press does not scroll: its click would miss.
    const reveal = () => {
      const focused = document.activeElement;
      const row = card.querySelector("[data-row]");
      if (!focused || focused === card || !card.contains(focused) || !row || row.contains(focused)) return;
      if (focused.matches("input, button") && !focused.matches(":focus-visible")) return;
      // Twice: the first scroll can be what lets the row stay in sight.
      for (let round = 0; round < 2; round++) {
        placeRow();
        const edge = card.hasAttribute("data-stuck") ? row.getBoundingClientRect().top : box.getBoundingClientRect().bottom;
        const covered = (focused.closest("label") ?? focused).getBoundingClientRect().bottom + 4 - edge;
        if (covered > 0) box.scrollTop += covered;
      }
    };
    // After the browser has scrolled the focused element into the box itself.
    const onFocus = () => requestAnimationFrame(reveal);
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(box);
    observer.observe(card);
    box.addEventListener("scroll", placeRow, { passive: true });
    card.addEventListener("focusin", onFocus);
    return () => {
      card.removeEventListener("focusin", onFocus);
      observer.disconnect();
      box.removeEventListener("scroll", placeRow);
    };
  }, [ref, on]);
}

interface CardFrameProps {
  tone: "pending" | "danger" | "done" | "plain";
  /** A new card that waits for a click. */
  waits: boolean;
  /** Fits itself to a short messages box (`useShortBox`). */
  fitsShortBox?: boolean;
  className?: string;
  children: ReactNode;
}

export function CardFrame({ tone, waits, fitsShortBox = false, className, children }: CardFrameProps) {
  const ref = useRef<HTMLDivElement>(null);
  useShortBox(ref, fitsShortBox);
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
      <CardContent className="flex flex-col gap-2 text-sm group-data-tight/card:gap-1.5">{children}</CardContent>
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
    <CardFrame
      tone={tone}
      waits
      fitsShortBox
      // Clipped, not hidden: a row cannot stay in sight inside a box that scrolls by itself.
      className="@container max-w-130 data-tight:overflow-clip data-tight:[--card-spacing:--spacing(2.5)]"
    >
      <p className="flex items-center gap-2 text-[15px] font-semibold [&>svg]:size-4.5 [&>svg]:shrink-0">
        {icon}
        {title}
      </p>
      {children}
    </CardFrame>
  );
}

/** A titled card's buttons, and why one is disabled. In sight at the lower edge of a short messages box (`useShortBox`). */
export function ActionRow({ children }: { children: ReactNode }) {
  return (
    <div
      data-row
      className="flex flex-col gap-2 border-transparent group-data-tight/card:-mx-(--card-spacing) group-data-tight/card:-mb-(--card-spacing) group-data-tight/card:gap-1 group-data-tight/card:border-t group-data-tight/card:px-(--card-spacing) group-data-tight/card:pt-1.5 group-data-tight/card:pb-2 group-data-stuck/card:sticky group-data-stuck/card:-bottom-1 group-data-stuck/card:z-10 group-data-stuck/card:border-border group-data-stuck/card:bg-card"
    >
      {children}
    </div>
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
    <div className="group-data-tight/card:flex group-data-tight/card:flex-wrap group-data-tight/card:items-baseline group-data-tight/card:gap-x-2">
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
