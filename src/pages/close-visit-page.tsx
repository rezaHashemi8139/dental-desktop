import { useEffect, useMemo, useRef, useState, type FocusEvent, type KeyboardEvent, type ReactNode, type Ref } from "react";
import { getRouteApi, Link, useBlocker, useNavigate } from "@tanstack/react-router";
import { ArrowRightIcon, ClipboardCheckIcon, LoaderCircleIcon, PlusIcon, Trash2Icon, TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { Session } from "@/auth/session";
import { can, useSession } from "@/auth/store";
import { atLocalTime, fromGregorian, localIsoDate, localTimeOfDay, toGregorian, useCalendar, useFormatDate, type Calendar } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { useLanguage } from "@/i18n/use-language";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { listAppointments, useAppointments, type Appointment } from "@/lib/appointments";
import { useSolarMonthEvents, type SolarMonth } from "@/lib/calendar-events";
import { beginCloseout, saveCloseout } from "@/lib/closeout";
import { listMedicalAlerts, type MedicalAlert } from "@/lib/medical-alerts";
import { formatFileNumber, getPatient, listLocalUsers, listTreatments, type LocalUser, type Patient, type Treatment } from "@/lib/patients";
import { listPayments, PAYMENT_METHODS, type PaymentList } from "@/lib/payments";
import { useSyncStatus } from "@/lib/sync";
import { listTreatmentFees, type TreatmentFeeList } from "@/lib/treatment-fees";
import { showVisitSaved } from "@/lib/visit-saved";
import { cn } from "@/lib/utils";
import {
  addDays,
  billOf,
  buildCloseoutInput,
  emptyRow,
  enteredParts,
  enteredRows,
  errorCount,
  hasContent,
  MAX_CLOSEOUT_TREATMENTS,
  nextAppointmentAt,
  NO_DOCTOR,
  normalizeTooth,
  overpayment,
  paymentAmount,
  paymentChoices,
  rowTotal,
  validate,
  type Bill,
  type CloseoutAccess,
  type CloseoutErrors,
  type CloseoutState,
  type PaymentChoice,
  type PaymentState,
  type TreatmentRow,
} from "@/lib/visit-closeout";
import { DoneBadge, TimeField, useAppointmentDoctorOptions } from "@/components/appointment-fields";
import { DateField } from "@/components/date-field";
import { FormField } from "@/components/form-field";
import { MoneyInput } from "@/components/money-input";
import { AlertChip } from "@/components/patient-medical-card";
import { CollapsibleBody, DisclosureChevron, PatientPageStatus, defaultPerformer, userNameIn } from "@/components/patient-parts";
import { SelectField } from "@/components/select-field";
import { SyncBadge } from "@/components/sync-badge";
import { TextareaField } from "@/components/textarea-field";
import { ToothChart } from "@/components/tooth-chart";
import { performedAt, useDoctorOptions, useTreatmentTypeOptions } from "@/components/treatment-fields";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

/** Where the page was opened from, and so where it goes back to (FR-25). */
export interface CloseVisitSearch {
  from: "home" | "patient";
  /** The row's appointment (from home). */
  appointment?: string;
  /** The home page's picked day. */
  day?: string;
}

const route = getRouteApi("/app/patients/$patientId/close-visit");

/** Every appointment from the visit's day on: the visit's own and the patient's future ones. */
const FAR_FUTURE = Number.MAX_SAFE_INTEGER;
const FRIDAY = 5;
const WEEK = 7;
const TWO_WEEKS = 14;
const SECTION = { treatments: "treatments", payment: "payment", next: "nextAppointment" } as const;
/** Room kept between a focused field and the sticky band or bar (AC-67). */
const FOCUS_MARGIN = 8;

/** Numbers and codes in the language's digits (AC-65): counts, row numbers, tooth codes. */
function useDigits() {
  const { language } = useLanguage();
  return (value: number | string) => String(value).replace(/\d/g, (digit) => Number(digit).toLocaleString(language.code));
}

/** The nearest ancestor that scrolls vertically (the app's page area). */
function scrollParent(element: HTMLElement): HTMLElement | null {
  for (let node = element.parentElement; node; node = node.parentElement) {
    const { overflowY } = getComputedStyle(node);
    if (overflowY === "auto" || overflowY === "scroll") return node;
  }
  return null;
}

/** What the page reads once when it opens, with the one-time token of its save (RC-4). */
interface Loaded {
  patient: Patient;
  alerts: MedicalAlert[];
  users: LocalUser[];
  /** The visit's day (Gregorian "YYYY-MM-DD"): the row's day, or today. */
  visitDay: string;
  /** The visit's appointment (FR-29), or null. */
  visit: Appointment | null;
  treatments: Treatment[];
  fees: TreatmentFeeList | null;
  payments: PaymentList | null;
  appointments: Appointment[];
  token: string;
}

async function loadVisit(patientId: string, search: CloseVisitSearch, session: Session): Promise<Loaded | null> {
  const visitDay = search.day ?? localIsoDate(Date.now());
  const finance = can(session, "finance.view");
  const [patient, alerts, users, treatments, fees, payments, appointments] = await Promise.all([
    getPatient(patientId),
    listMedicalAlerts(patientId),
    listLocalUsers(),
    can(session, "treatments.view") ? listTreatments(patientId) : Promise.resolve([]),
    finance ? listTreatmentFees(patientId) : Promise.resolve(null),
    finance ? listPayments(patientId) : Promise.resolve(null),
    can(session, "appointments.view") ? listAppointments(atLocalTime(visitDay, "00:00"), FAR_FUTURE, patientId) : Promise.resolve([]),
  ]);
  if (!patient) return null;
  // From a row, that row's appointment; from the patient page, the single one today not done yet.
  const todays = appointments.filter((appointment) => localIsoDate(appointment.scheduledAt) === visitDay && appointment.status !== "done");
  const visit = search.appointment
    ? (appointments.find((appointment) => appointment.id === search.appointment) ?? null)
    : todays.length === 1
      ? todays[0]
      : null;
  const token = await beginCloseout(patientId, visit?.id ?? null);
  return { patient, alerts, users, visitDay, visit, treatments, fees, payments, appointments, token };
}

/**
 * Closing one patient's visit on one page (D-069, D-071): what was done with its fee, what the patient paid now,
 * the next appointment and the visit's appointment marked done, saved together or not at all by Rust
 * (src-tauri/src/closeout.rs), which checks everything again. Nothing is kept once the page closes (RC-9).
 */
export function CloseVisitPage() {
  const session = useSession();
  const { patientId } = route.useParams();
  const search = route.useSearch();
  const [loaded, setLoaded] = useState<Loaded | null | undefined>(undefined);
  const [error, setError] = useState<RustMessage | null>(null);
  const userId = session?.userId;

  useEffect(() => {
    if (!session) return;
    let active = true;
    loadVisit(patientId, search, session).then(
      (result) => active && setLoaded(result),
      (e) => active && setError(toRustMessage(e)),
    );
    return () => {
      active = false;
    };
    // Read once per opening: the token belongs to this patient, appointment and user.
  }, [patientId, search.appointment, userId]);

  if (!session) return null;
  if (error || !loaded) return <PatientPageStatus backTo={patientId} error={error} loading={loaded === undefined} />;
  return <CloseVisitForm key={loaded.token} loaded={loaded} search={search} session={session} />;
}

function CloseVisitForm({ loaded, search, session }: { loaded: Loaded; search: CloseVisitSearch; session: Session }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const formatMoney = useFormatMoney();
  const formatDate = useFormatDate();
  const digits = useDigits();
  const { patient, users, visit, visitDay } = loaded;
  const name = `${patient.firstName} ${patient.lastName}`;
  const userName = userNameIn(users);
  const doctorLabel = (id: string | null | undefined) =>
    !id || id === NO_DOCTOR ? t("appointments.noDoctor") : (userName(id) ?? t("treatments.performedByUnknown"));
  const separator = t("roles.editor.listSeparator");

  const access: CloseoutAccess = {
    treatments: can(session, "treatments.create"),
    finance: can(session, "finance.record"),
    appointments: can(session, "appointments.create"),
    markDone: !!visit && visit.status !== "done" && can(session, "appointments.edit"),
  };
  const nextKey = useRef(1);
  const [typed, setState] = useState<CloseoutState>(() => {
    const visitDoctor = visit?.doctorId && users.some((user) => user.id === visit.doctorId && user.isDoctor) ? visit.doctorId : "";
    const performer = visitDoctor || defaultPerformer(session, users);
    const lastMethod = loaded.payments?.payments.find((payment) => payment.kind === "payment")?.method ?? "cash";
    const now = Date.now();
    return {
      rows: [emptyRow(0, visitDay, performer)],
      payment: {
        choice: null,
        otherAmount: null,
        method: lastMethod,
        reference: "",
        paidOn: localIsoDate(now),
        paidTime: localTimeOfDay(now),
        notes: "",
        advance: false,
      },
      next: { scheduledOn: "", scheduledTime: "", doctorId: performer || NO_DOCTOR },
      markDone: access.markDone,
    };
  });
  const [nextDoctorPicked, setNextDoctorPicked] = useState(false);
  const [attempted, setAttempted] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<RustMessage | null>(null);
  const [focusRequest, setFocusRequest] = useState(0);
  const saved = useRef(false);
  const scrollRef = useRef<HTMLDivElement>(null);
  const bandRef = useRef<HTMLDivElement>(null);
  const barRef = useRef<HTMLDivElement>(null);
  const [summaryOpen, setSummaryOpen] = useState(false);

  const bill = billOf(loaded.payments?.debt ?? 0, typed.rows);
  // A choice no longer offered (the fees changed) counts as none.
  const choice = typed.payment.choice;
  const state = choice !== null && !paymentChoices(bill).includes(choice) ? { ...typed, payment: { ...typed.payment, choice: null } } : typed;
  const errors = validate(state, access, bill, Date.now(), atLocalTime);
  const shownErrors: CloseoutErrors = attempted ? errors : { rows: {}, payment: {}, next: {} };
  const content = hasContent(state, access, bill);
  const lost = enteredParts(state, access);

  // Focus starts in the first treatment's type, or the first field of the page (design, TC-16).
  useEffect(() => {
    const first =
      document.getElementById(`close-visit-row-${typed.rows[0]?.key}-type`) ??
      scrollRef.current?.querySelector<HTMLElement>('input:not([disabled]), [role="combobox"], [role="radio"], textarea');
    first?.focus({ preventScroll: true });
  }, []);

  /** Keeps a focused field clear of the sticky band and bar (AC-67, QA BUG-04). */
  function keepFocusedInView(event: FocusEvent<HTMLDivElement>) {
    const target = event.target;
    if (!(target instanceof HTMLElement) || bandRef.current?.contains(target) || barRef.current?.contains(target)) return;
    requestAnimationFrame(() => {
      const scroller = scrollParent(target);
      const band = bandRef.current?.getBoundingClientRect();
      const bar = barRef.current?.getBoundingClientRect();
      if (!scroller || !band || !bar) return;
      const rect = target.getBoundingClientRect();
      const top = band.bottom + FOCUS_MARGIN;
      const bottom = bar.top - FOCUS_MARGIN;
      if (rect.top < top) scroller.scrollBy({ top: rect.top - top });
      else if (rect.bottom > bottom) scroller.scrollBy({ top: Math.min(rect.bottom - bottom, rect.top - top) });
    });
  }

  useEffect(() => {
    if (focusRequest === 0) return;
    const first = scrollRef.current?.querySelector<HTMLElement>('[aria-invalid="true"], [data-failure]');
    first?.focus();
    first?.scrollIntoView({ block: "center" });
  }, [focusRequest]);

  const blocker = useBlocker({ shouldBlockFn: () => !saved.current && lost.length > 0, withResolver: true });

  function goBack() {
    if (search.from === "home") void navigate({ to: "/home", search: search.day ? { day: search.day } : {} });
    else void navigate({ to: "/patients/$patientId", params: { patientId: patient.id } });
  }

  function update(change: (state: CloseoutState) => CloseoutState) {
    setState(change);
    setFailure(null);
  }

  function updateRow(key: number, change: Partial<TreatmentRow>) {
    update((current) => {
      const rows = current.rows.map((row) => (row.key === key ? { ...row, ...change } : row));
      // The next appointment's doctor follows the first treatment's until picked (FR-19).
      const first = rows[0]?.performedBy;
      const next = !nextDoctorPicked && key === current.rows[0]?.key && first ? { ...current.next, doctorId: first } : current.next;
      return { ...current, rows, next };
    });
  }

  const summary = summaryLines();

  async function save() {
    if (saving) return;
    setAttempted(true);
    if (errorCount(errors) > 0) {
      setFocusRequest((request) => request + 1);
      return;
    }
    if (!content) return;
    setSaving(true);
    setFailure(null);
    try {
      await saveCloseout(buildCloseoutInput(loaded.token, state, access, bill, (iso) => performedAt(iso), atLocalTime));
      saved.current = true;
      showVisitSaved({ patientId: patient.id, patientName: name, lines: summary.filter((line) => line.saved).map((line) => line.text) });
      goBack();
    } catch (e) {
      setFailure(toRustMessage(e));
      setFocusRequest((request) => request + 1);
    } finally {
      setSaving(false);
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    // Ctrl+Enter saves from any field; Enter alone never does (FR-24a). Esc does nothing (FR-26).
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void save();
    }
  }

  /** One line per part: what will be saved, or that it will not (FR-23). Money only with finance.view. */
  function summaryLines(): { text: string; saved: boolean; pending?: boolean }[] {
    const lines: { text: string; saved: boolean; pending?: boolean }[] = [];
    if (access.treatments) {
      const rows = enteredRows(state.rows);
      const total = rows.reduce((sum, row) => sum + rowTotal(row), 0);
      lines.push(
        rows.length === 0
          ? { text: t("visitCloseout.sum.noTreatments"), saved: false }
          : {
              text: access.finance
                ? t("visitCloseout.sum.treatmentsAmount", { count: digits(rows.length), amount: formatMoney(total) })
                : t("visitCloseout.sum.treatments", { count: digits(rows.length) }),
              saved: true,
            },
      );
    }
    if (access.finance) {
      const amount = paymentAmount(state.payment, bill);
      const method = t(`payments.methods.${state.payment.method as (typeof PAYMENT_METHODS)[number]}`);
      const extra = overpayment(amount, bill);
      if (state.payment.choice === null) {
        lines.push({ text: bill.hasFees ? t("visitCloseout.sum.payNotChosen") : t("visitCloseout.sum.payNotSaved"), saved: false, pending: bill.hasFees });
      } else if (amount === null || amount <= 0) {
        lines.push({ text: bill.due > 0 ? t("visitCloseout.sum.payOwed", { amount: formatMoney(bill.due) }) : t("visitCloseout.sum.payNotSaved"), saved: false });
      } else {
        lines.push({
          text:
            extra > 0
              ? t("visitCloseout.sum.paidAdvance", { amount: formatMoney(amount), method, extra: formatMoney(extra) })
              : t("visitCloseout.sum.paid", { amount: formatMoney(amount), method }),
          saved: true,
        });
      }
    }
    if (access.appointments) {
      const { scheduledOn, scheduledTime } = state.next;
      // Only a whole time is formatted: a time still being typed is "incomplete" (QA BUG-01).
      const at = nextAppointmentAt(state.next, atLocalTime);
      if (at !== null) {
        lines.push({
          text: t("visitCloseout.sum.next", {
            date: formatDate(at, { dateStyle: "full" }),
            time: formatDate(at, { timeStyle: "short" }),
            doctor: doctorLabel(state.next.doctorId),
          }),
          saved: true,
        });
      } else if (scheduledOn || scheduledTime || scheduledOn === null) {
        lines.push({ text: t("visitCloseout.sum.nextIncomplete"), saved: false, pending: true });
      } else {
        lines.push({ text: t("visitCloseout.sum.noNext"), saved: false });
      }
    }
    if (access.markDone && state.markDone && visit) {
      lines.push({ text: t("visitCloseout.sum.done", { time: formatDate(visit.scheduledAt, { timeStyle: "short" }), doctor: doctorLabel(visit.doctorId) }), saved: true });
    }
    return lines;
  }

  const hidden = [
    !access.treatments && t("visitCloseout.parts.treatments"),
    !access.finance && t("visitCloseout.parts.payment"),
    !access.appointments && t("visitCloseout.parts.next"),
    visit && visit.status !== "done" && !can(session, "appointments.edit") && t("visitCloseout.parts.done"),
  ].filter(Boolean);
  const failureSection = typeof failure?.params?.section === "string" ? failure.params.section : null;
  const failureRow = typeof failure?.params?.row === "number" ? failure.params.row : null;
  const failureText = failure ? translateFailure(failure) : null;
  const count = errorCount(shownErrors);
  const onlyDone = content && access.markDone && state.markDone && summary.filter((line) => line.saved).length === 1;
  const visitTime = visit ? formatDate(visit.scheduledAt, { timeStyle: "short" }) : "";
  const visitDoctor = visit ? doctorLabel(visit.doctorId) : "";
  const pending = summary.filter((line) => line.pending).length;

  return (
    <div
      data-page-align="top"
      data-unsaved={lost.length > 0 || undefined}
      onKeyDown={onKeyDown}
      onFocus={keepFocusedInView}
      className="@container flex w-full max-w-7xl flex-col"
    >
      <Band ref={bandRef} loaded={loaded} search={search} onBack={goBack} />

      <div ref={scrollRef} className="flex flex-col gap-3 py-3">
        {hidden.length > 0 && <p className="text-sm text-muted-foreground">{t("visitCloseout.hiddenParts", { parts: hidden.join(separator) })}</p>}
        <AlreadyToday loaded={loaded} />

        {access.treatments && (
          <TreatmentsSection
            rows={state.rows}
            users={users}
            finance={access.finance}
            todays={loaded.treatments.filter((treatment) => localIsoDate(treatment.performedAt) === visitDay)}
            errors={shownErrors.rows}
            failure={failureSection === SECTION.treatments ? { row: failureRow, text: failureText } : null}
            onChange={updateRow}
            onAdd={() =>
              update((current) => ({
                ...current,
                rows: [...current.rows, emptyRow(nextKey.current++, visitDay, current.rows[current.rows.length - 1]?.performedBy ?? "")],
              }))
            }
            onRemove={(key) => update((current) => ({ ...current, rows: current.rows.filter((row) => row.key !== key) }))}
          />
        )}

        {access.finance && (
          <PaymentSection
            payment={state.payment}
            bill={bill}
            errors={shownErrors.payment}
            failure={failureSection === SECTION.payment ? failureText : null}
            onChange={(change) => update((current) => ({ ...current, payment: { ...current.payment, ...change } }))}
          />
        )}

        {access.appointments && (
          <NextAppointmentSection
            loaded={loaded}
            next={state.next}
            errors={shownErrors.next}
            failure={failureSection === SECTION.next ? failureText : null}
            onChange={(change) => update((current) => ({ ...current, next: { ...current.next, ...change } }))}
            onDoctorPicked={() => setNextDoctorPicked(true)}
          />
        )}
      </div>

      {/* The confirm bar: never scrolls away (FR-23). */}
      <div ref={barRef} className="sticky -bottom-6 z-10 -mx-6 -mb-6 flex flex-col gap-2 border-t bg-background/95 px-6 py-3 backdrop-blur">
        {(count > 0 || failure) && (
          <div role="alert" className="flex flex-wrap items-center gap-2 text-sm text-destructive">
            <TriangleAlertIcon className="size-4 shrink-0" />
            <span>{count > 0 ? t("visitCloseout.errorsBar", { count: digits(count) }) : `${t("visitCloseout.saveFailed")} ${failureText}`}</span>
            {count > 0 && (
              <Button variant="link" size="xs" onClick={() => setFocusRequest((request) => request + 1)}>
                {t("visitCloseout.firstError")}
              </Button>
            )}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          {/* Below 40rem the summary folds behind a toggle, with the count of incomplete parts (design, F3). */}
          <Button
            variant="link"
            size="xs"
            className="px-0 @min-[40rem]:hidden"
            aria-expanded={summaryOpen}
            aria-controls="close-visit-summary"
            onClick={() => setSummaryOpen((open) => !open)}
          >
            {t("visitCloseout.sum.toggle")}
            {pending > 0 && <span className="text-amber-800 dark:text-amber-300">({t("visitCloseout.sum.pending", { count: digits(pending) })})</span>}
            <DisclosureChevron open={summaryOpen} />
          </Button>
          <ul
            id="close-visit-summary"
            className={cn(
              "min-w-0 flex-wrap gap-x-4 gap-y-0.5 text-sm @min-[40rem]:flex @min-[40rem]:min-w-[16rem] @min-[40rem]:flex-1",
              summaryOpen ? "flex basis-full" : "hidden",
            )}
            data-guide={t("guide.closeVisit.summary")}
            data-guide-title={t("visitCloseout.sum.toggle")}
          >
            {summary.map((line) => (
              <li
                key={line.text}
                className={cn(line.saved ? "font-medium" : "text-muted-foreground", line.pending && "text-amber-800 dark:text-amber-300")}
              >
                {line.text}
              </li>
            ))}
            {!content && <li className="text-muted-foreground">{t("visitCloseout.nothing")}</li>}
            {onlyDone && <li className="text-muted-foreground">{t("visitCloseout.onlyDone")}</li>}
          </ul>
          {access.markDone && visit && (
            <div
              className="flex items-center gap-2"
              data-guide={t("guide.closeVisit.done")}
              data-guide-title={t("visitCloseout.parts.done")}
            >
              <Checkbox
                id="close-visit-done"
                checked={state.markDone}
                onCheckedChange={(checked) => update((current) => ({ ...current, markDone: checked === true }))}
              />
              <Label htmlFor="close-visit-done" className="font-normal">
                <span className="@max-[40rem]:hidden">{t("visitCloseout.markDone", { time: visitTime, doctor: visitDoctor })}</span>
                <span className="@min-[40rem]:hidden">{t("visitCloseout.markDoneShort", { time: visitTime, doctor: visitDoctor })}</span>
              </Label>
            </div>
          )}
          {visit?.status === "done" && (
            <span className="flex items-center gap-2 text-sm text-muted-foreground">
              <DoneBadge />
              <span className="@max-[40rem]:hidden">{t("visitCloseout.alreadyDone", { time: visitTime })}</span>
              <span className="tabular-nums @min-[40rem]:hidden">{visitTime}</span>
            </span>
          )}
          <div className="flex gap-2">
            <Button variant="outline" onClick={goBack} disabled={saving}>
              {t("visitCloseout.cancel")}
            </Button>
            <Tooltip>
              <TooltipTrigger asChild>
                {/* A disabled button gets no pointer events: the tooltip sits on a wrapper. */}
                <span tabIndex={content ? -1 : 0} data-guide={t("guide.closeVisit.save")}>
                  <Button onClick={() => void save()} disabled={saving || !content}>
                    {saving && <LoaderCircleIcon className="animate-spin" />}
                    {saving ? t("visitCloseout.saving") : t("visitCloseout.save")}
                  </Button>
                </span>
              </TooltipTrigger>
              <TooltipContent>{content ? t("visitCloseout.saveShortcut") : t("visitCloseout.nothing")}</TooltipContent>
            </Tooltip>
          </div>
        </div>
      </div>

      <Dialog open={blocker.status === "blocked"} onOpenChange={(open) => !open && blocker.reset?.()}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>{t("visitCloseout.leave.title")}</DialogTitle>
            <DialogDescription>
              {t("visitCloseout.leave.desc", { parts: lost.map((part) => t(`visitCloseout.parts.${part}`)).join(separator) })}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => blocker.reset?.()}>
              {t("visitCloseout.leave.keep")}
            </Button>
            <Button variant="destructive" onClick={() => blocker.proceed?.()}>
              {t("visitCloseout.leave.discard")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

/** A refusal from Rust; a missing permission is named by its label on the roles page. */
function translateFailure(failure: RustMessage): string {
  const permission = failure.params?.permission;
  if (typeof permission !== "string") return translateMessage(failure);
  const label = translateMessage({ key: `roles.permissions.${permission}` });
  return translateMessage({ ...failure, params: { ...failure.params, permission: label } });
}

/** Who the visit is for (AC-7..AC-9): never scrolls away; at narrow widths one wrapping line (F3). */
function Band({
  ref,
  loaded,
  search,
  onBack,
}: {
  ref: Ref<HTMLDivElement>;
  loaded: Loaded;
  search: CloseVisitSearch;
  onBack: () => void;
}) {
  const { t, i18n } = useTranslation();
  const formatDate = useFormatDate();
  const { patient, alerts, visit, users } = loaded;
  const doctor = visit?.doctorId ? userNameIn(users)(visit.doctorId) : null;
  const ordered = [...alerts].sort((a, b) => severityOrder(a) - severityOrder(b));
  return (
    <div
      ref={ref}
      className="sticky -top-6 z-10 -mx-6 -mt-6 flex flex-col gap-1.5 border-b bg-background/95 px-6 pt-6 pb-3 backdrop-blur"
      data-guide={t("guide.closeVisit.patient")}
      data-guide-title={`${patient.firstName} ${patient.lastName}`}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <Button variant="ghost" size="sm" className="max-w-full" onClick={onBack}>
          <ArrowRightIcon data-icon="inline-start" className="ltr:rotate-180" />
          {/* Names the patient (AC-7); a long name may be cut here, it is whole in the heading beside it. */}
          <span className="truncate">
            {t(search.from === "home" ? "visitCloseout.back.home" : "visitCloseout.back.patient", {
              name: `${patient.firstName} ${patient.lastName}`,
            })}
          </span>
        </Button>
        <span className="text-sm text-muted-foreground @max-[40rem]:hidden">{t("visitCloseout.title")}</span>
        <h1 dir="auto" className="text-base font-semibold [overflow-wrap:anywhere] @min-[40rem]:text-lg">
          {patient.firstName} {patient.lastName}
        </h1>
        {patient.fatherName && <span className="text-sm text-muted-foreground">{t("patients.fatherShort", { name: patient.fatherName })}</span>}
        <span className="text-sm">
          <span className="sr-only">{t("patients.fields.identityCode")}: </span>
          <span dir="ltr">{patient.identity}</span>
        </span>
        <span className="text-sm text-muted-foreground">
          {t("patients.fileShort", { number: formatFileNumber(patient.fileNumber, i18n.language) })}
        </span>
        <SyncBadge state={patient.syncState} />
        {visit && (
          <span className="text-sm text-muted-foreground @max-[40rem]:hidden">
            {t("visitCloseout.fromAppointment", {
              date: formatDate(visit.scheduledAt, { dateStyle: "medium" }),
              time: formatDate(visit.scheduledAt, { timeStyle: "short" }),
              doctor: visit.doctorId ? (doctor ?? t("treatments.performedByUnknown")) : t("appointments.noDoctor"),
            })}
          </span>
        )}
      </div>
      {ordered.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {ordered.map((alert) => (
            <AlertChip key={alert.entryId} alert={alert} full />
          ))}
        </div>
      )}
    </div>
  );
}

const SEVERITY_ORDER = { critical: 0, warning: 1, info: 2 } as const;
function severityOrder(alert: MedicalAlert): number {
  return SEVERITY_ORDER[alert.severity];
}

/** A section of the form: its title, an optional note, its fields and, from 55rem, a helper beside them. */
function Section({
  title,
  guide,
  note,
  children,
  aside,
}: {
  title: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  note?: ReactNode;
  children: ReactNode;
  aside?: ReactNode;
}) {
  return (
    <section className="rounded-xl border bg-card p-4 text-card-foreground" data-guide={guide} data-guide-title={title}>
      <h2 className="text-base font-semibold">{title}</h2>
      {note && <div className="mt-0.5 text-sm text-muted-foreground">{note}</div>}
      <div className={cn("mt-3 grid gap-4", aside && "@min-[55rem]:grid-cols-[minmax(0,1fr)_minmax(0,22rem)]")}>
        <div className="flex min-w-0 flex-col gap-4">{children}</div>
        {aside && <div className="min-w-0">{aside}</div>}
      </div>
    </section>
  );
}

/** What was already recorded for the patient on the visit's day, and their future appointments. */
function AlreadyToday({ loaded }: { loaded: Loaded }) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const formatDate = useFormatDate();
  const digits = useDigits();
  const { treatments, fees, payments, appointments, visit, visitDay, users } = loaded;
  const userName = userNameIn(users);
  const todays = treatments.filter((treatment) => localIsoDate(treatment.performedAt) === visitDay);
  const paid = (payments?.payments ?? []).filter((payment) => payment.kind === "payment" && localIsoDate(payment.paidAt) === visitDay);
  const now = Date.now();
  const upcoming = appointments.filter((appointment) => appointment.scheduledAt > now && appointment.id !== visit?.id);
  if (todays.length === 0 && paid.length === 0 && upcoming.length === 0) return null;
  const feeOf = (id: string) => fees?.fees.find((fee) => fee.treatmentId === id);
  return (
    <section
      className="rounded-xl border bg-muted/40 p-4 text-sm"
      data-guide={t("guide.closeVisit.today")}
      data-guide-title={t("visitCloseout.today.title")}
    >
      <h2 className="font-semibold">{t("visitCloseout.today.title")}</h2>
      <ul className="mt-2 flex flex-col gap-1">
        {todays.map((treatment) => {
          const fee = feeOf(treatment.id);
          return (
            <li key={treatment.id} className="flex flex-wrap gap-x-2">
              <span className="font-medium">{treatment.treatmentTypeName ?? treatment.procedure}</span>
              {treatment.tooth && <span dir="ltr">{digits(treatment.tooth)}</span>}
              <span>{treatment.performedBy ? (userName(treatment.performedBy) ?? t("treatments.performedByUnknown")) : t("treatments.performedByNone")}</span>
              {fees && (
                <span className="text-muted-foreground">{fee ? formatMoney(fee.total) : t("visitCloseout.today.noFeeHere")}</span>
              )}
            </li>
          );
        })}
        {paid.map((payment) => (
          <li key={payment.id}>
            {t("visitCloseout.today.payment", { amount: formatMoney(payment.amount), method: t(`payments.methods.${payment.method}`) })}
          </li>
        ))}
        {upcoming.map((appointment) => (
          <li key={appointment.id}>
            {t("visitCloseout.today.upcoming")} {formatDate(appointment.scheduledAt, { dateStyle: "full", timeStyle: "short" })}
          </li>
        ))}
      </ul>
    </section>
  );
}

function TreatmentsSection({
  rows,
  users,
  finance,
  todays,
  errors,
  failure,
  onChange,
  onAdd,
  onRemove,
}: {
  rows: TreatmentRow[];
  users: LocalUser[];
  finance: boolean;
  todays: Treatment[];
  errors: CloseoutErrors["rows"];
  failure: { row: number | null; text: string | null } | null;
  onChange: (key: number, change: Partial<TreatmentRow>) => void;
  onAdd: () => void;
  onRemove: (key: number) => void;
}) {
  const { t } = useTranslation();
  const digits = useDigits();
  const full = rows.length >= MAX_CLOSEOUT_TREATMENTS;
  return (
    <Section title={t("visitCloseout.treatments")} guide={t("guide.closeVisit.treatments")}>
      {failure && failure.row === null && <SectionFailure text={failure.text} />}
      {rows.map((row, index) => (
        <TreatmentRowFields
          key={row.key}
          row={row}
          index={index}
          users={users}
          finance={finance}
          todays={todays}
          errors={errors[index] ?? {}}
          failure={failure?.row === index ? failure.text : null}
          onChange={(change) => onChange(row.key, change)}
          onRemove={index > 0 ? () => onRemove(row.key) : undefined}
        />
      ))}
      <div className="flex flex-wrap items-center gap-2">
        <Button variant="outline" size="sm" onClick={onAdd} disabled={full} data-guide={t("guide.closeVisit.addTreatment")}>
          <PlusIcon data-icon="inline-start" />
          {t("visitCloseout.addRow")}
        </Button>
        {full && <span className="text-xs text-muted-foreground">{t("visitCloseout.maxRows", { max: digits(MAX_CLOSEOUT_TREATMENTS) })}</span>}
      </div>
    </Section>
  );
}

function TreatmentRowFields({
  row,
  index,
  users,
  finance,
  todays,
  errors,
  failure,
  onChange,
  onRemove,
}: {
  row: TreatmentRow;
  index: number;
  users: LocalUser[];
  finance: boolean;
  todays: Treatment[];
  errors: CloseoutErrors["rows"][number];
  failure: string | null;
  onChange: (change: Partial<TreatmentRow>) => void;
  onRemove?: () => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const digits = useDigits();
  const performers = useDoctorOptions(users);
  const { options: types, noActiveTypes } = useTreatmentTypeOptions();
  const [chartOpen, setChartOpen] = useState(false);
  const [discountOpen, setDiscountOpen] = useState(row.discount !== null);
  const [detailsOpen, setDetailsOpen] = useState(row.procedure !== "" || row.notes !== "");
  const id = `close-visit-row-${row.key}`;
  const tooth = normalizeTooth(row.tooth);
  const duplicate =
    row.treatmentTypeId !== "" &&
    todays.find((treatment) => treatment.treatmentTypeId === row.treatmentTypeId && treatment.tooth === (tooth ?? row.tooth));
  const field = (key: keyof CloseoutErrors["rows"][number]) => (errors[key] ? t(errors[key] as "visitCloseout.toothInvalid") : null);
  const chart = (suffix: string) => (
    <ToothChart
      id={`${id}-${suffix}`}
      label={t("treatments.fields.tooth")}
      hint={t("visitCloseout.chartHint")}
      value={tooth ?? ""}
      onChange={(code) => onChange({ tooth: code })}
    />
  );

  return (
    <fieldset className="flex flex-col gap-3 rounded-lg border p-3">
      <legend className="flex w-full items-center justify-between gap-2 px-1 text-sm font-medium">
        {t("visitCloseout.row", { n: digits(index + 1) })}
        {onRemove && (
          <Button variant="ghost" size="icon-xs" className="text-destructive" aria-label={t("visitCloseout.removeRow", { n: digits(index + 1) })} onClick={onRemove}>
            <Trash2Icon />
          </Button>
        )}
      </legend>
      {failure && <SectionFailure text={failure} />}
      {/* From 55rem of page the chart sits inline at the row's end; below that, behind its toggle (design, F3). */}
      <div className="grid gap-4 @min-[55rem]:grid-cols-[minmax(0,1fr)_minmax(0,22rem)]">
        <div className="flex min-w-0 flex-col gap-3">
          <SelectField
            id={`${id}-type`}
            label={t("treatments.fields.type")}
            placeholder={t("treatments.typePlaceholder")}
            error={field("treatmentTypeId")}
            options={types}
            value={row.treatmentTypeId}
            onValueChange={(value) => onChange({ treatmentTypeId: value })}
          />
          {noActiveTypes && <p className="-mt-2 text-xs text-muted-foreground">{t("treatments.hints.noTypes")}</p>}
          <div className="grid gap-3 @min-[40rem]:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <FormField
                id={`${id}-tooth`}
                label={t("treatments.fields.tooth")}
                hint={t("visitCloseout.toothHint")}
                error={field("tooth")}
                dir="ltr"
                className="rtl:text-end"
                value={row.tooth}
                onChange={(event) => onChange({ tooth: event.target.value })}
              />
              <Button
                variant="link"
                size="xs"
                className="self-start px-0 @min-[55rem]:hidden"
                aria-expanded={chartOpen}
                aria-controls={`${id}-chart`}
                onClick={() => setChartOpen((open) => !open)}
              >
                {t("visitCloseout.chartToggle")}
                <DisclosureChevron open={chartOpen} />
              </Button>
            </div>
            <SelectField
              id={`${id}-doctor`}
              label={t("treatments.fields.performedBy")}
              placeholder={t("treatments.performedByNone")}
              error={field("performedBy")}
              options={performers}
              value={row.performedBy}
              onValueChange={(value) => onChange({ performedBy: value })}
            />
          </div>
          {/* Out of the Tab order while closed; the typed field is the keyboard path. */}
          <div className="@min-[55rem]:hidden">
            <CollapsibleBody id={`${id}-chart`} open={chartOpen}>
              {chart("chart-narrow")}
            </CollapsibleBody>
          </div>
          {/* Beside the inline chart (55rem to 72rem) the date gets the whole width, or its day is cut (QA BUG-09). */}
          <div className="grid gap-3 @min-[40rem]:grid-cols-2 @min-[55rem]:grid-cols-1 @min-[72rem]:grid-cols-2">
            {finance ? (
              <div className="flex flex-col gap-1.5">
                <Label htmlFor={`${id}-fee`} className="mb-1">
                  {t("treatments.fields.fee")}
                </Label>
                <MoneyInput
                  id={`${id}-fee`}
                  disabled={row.noCharge}
                  aria-invalid={!!errors.fee}
                  aria-describedby={errors.fee ? `${id}-fee-error` : undefined}
                  value={row.noCharge ? null : row.fee}
                  onChange={(fee) => onChange({ fee })}
                />
                {errors.fee && (
                  <p id={`${id}-fee-error`} className="text-xs text-destructive">
                    {field("fee")}
                  </p>
                )}
                <div className="flex items-center gap-2">
                  <Checkbox
                    id={`${id}-no-charge`}
                    checked={row.noCharge}
                    onCheckedChange={(checked) => onChange({ noCharge: checked === true })}
                  />
                  <Label htmlFor={`${id}-no-charge`} className="font-normal">
                    {t("visitCloseout.noCharge")}
                  </Label>
                </div>
              </div>
            ) : (
              <p className="text-sm text-muted-foreground">{t("visitCloseout.feeByOthers")}</p>
            )}
            <DateField
              id={`${id}-date`}
              label={t("treatments.fields.performedOn")}
              error={field("performedOn")}
              value={row.performedOn}
              onChange={(performedOn) => onChange({ performedOn })}
            />
          </div>
          {duplicate && (
            <p className="flex items-start gap-1.5 text-sm text-amber-800 dark:text-amber-300">
              <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" />
              {t("visitCloseout.duplicate", { type: duplicate.treatmentTypeName ?? "", tooth: duplicate.tooth ? digits(duplicate.tooth) : "-" })}
            </p>
          )}
          <div className="flex flex-wrap gap-x-4">
            {finance && !row.noCharge && (
              <Button variant="link" size="xs" className="px-0" aria-expanded={discountOpen} onClick={() => setDiscountOpen((open) => !open)}>
                {t("visitCloseout.discountToggle")}
                <DisclosureChevron open={discountOpen} />
              </Button>
            )}
            <Button variant="link" size="xs" className="px-0" aria-expanded={detailsOpen} onClick={() => setDetailsOpen((open) => !open)}>
              {t("visitCloseout.details")}
              <DisclosureChevron open={detailsOpen} />
            </Button>
          </div>
          {finance && !row.noCharge && discountOpen && (
            <div className="flex flex-col gap-1.5 @min-[40rem]:w-1/2">
              <Label htmlFor={`${id}-discount`} className="mb-1">
                {t("treatments.fields.discount")}
              </Label>
              <MoneyInput
                id={`${id}-discount`}
                aria-invalid={!!errors.discount}
                value={row.discount}
                onChange={(discount) => onChange({ discount })}
              />
              <p className={errors.discount ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
                {errors.discount
                  ? field("discount")
                  : row.fee && row.discount && row.discount <= row.fee
                    ? t("treatments.hints.payable", { amount: formatMoney(row.fee - row.discount) })
                    : t("treatments.hints.discount")}
              </p>
            </div>
          )}
          {detailsOpen && (
            <div className="flex flex-col gap-3">
              <FormField
                id={`${id}-procedure`}
                label={t("treatments.fields.procedure")}
                hint={t("treatments.hints.procedure")}
                maxLength={200}
                value={row.procedure}
                onChange={(event) => onChange({ procedure: event.target.value })}
              />
              <TextareaField
                id={`${id}-notes`}
                label={t("treatments.fields.notes")}
                maxLength={5000}
                rows={2}
                value={row.notes}
                onChange={(event) => onChange({ notes: event.target.value })}
              />
            </div>
          )}
        </div>
        <div className="hidden min-w-0 @min-[55rem]:block">{chart("chart-wide")}</div>
      </div>
    </fieldset>
  );
}

function SectionFailure({ text }: { text: string | null }) {
  const { t } = useTranslation();
  return (
    <Alert variant="destructive" data-failure tabIndex={-1}>
      <AlertDescription>
        {t("visitCloseout.saveFailed")} {text}
      </AlertDescription>
    </Alert>
  );
}

function PaymentSection({
  payment,
  bill,
  errors,
  failure,
  onChange,
}: {
  payment: PaymentState;
  bill: Bill;
  errors: CloseoutErrors["payment"];
  failure: string | null;
  onChange: (change: Partial<PaymentState>) => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const [moreOpen, setMoreOpen] = useState(false);
  const choices = paymentChoices(bill);
  const amount = paymentAmount(payment, bill);
  const extra = overpayment(amount, bill);
  const methods = PAYMENT_METHODS.map((method) => ({ value: method, label: t(`payments.methods.${method}`) }));
  const field = (key: keyof CloseoutErrors["payment"]) => (errors[key] ? t(errors[key] as "visitCloseout.pay.required") : null);
  const choiceLabel: Record<PaymentChoice, { title: string; sub: string }> = {
    full: { title: t("visitCloseout.pay.full"), sub: formatMoney(Math.max(bill.due, 0)) },
    todayOnly: { title: t("visitCloseout.pay.todayOnly"), sub: formatMoney(bill.visitFees) },
    none: { title: t("visitCloseout.pay.none"), sub: t("visitCloseout.pay.noneSub") },
    other: { title: t("visitCloseout.pay.other"), sub: t("visitCloseout.pay.otherSub") },
  };
  const after = bill.due - (amount ?? 0);

  return (
    <Section
      title={t("visitCloseout.pay.title")}
      guide={t("guide.closeVisit.payment")}
      note={t("payments.localOnly")}
      aside={
        <dl className="flex flex-col gap-1 rounded-lg border p-3 text-sm">
          <BillLine
            label={bill.debtBefore < 0 ? t("visitCloseout.bill.creditBefore") : t("visitCloseout.bill.debtBefore")}
            value={formatMoney(Math.abs(bill.debtBefore))}
          />
          <BillLine label={t("visitCloseout.bill.visitFees")} value={formatMoney(bill.visitFees)} />
          <BillLine label={t("visitCloseout.bill.paidNow")} value={payment.choice === null ? t("visitCloseout.bill.notChosen") : formatMoney(amount ?? 0)} />
          <div className="mt-1 border-t pt-2">
            {payment.choice === null && bill.due > 0 ? (
              <BillLine label={t("visitCloseout.bill.due")} value={formatMoney(bill.due)} strong />
            ) : after > 0 ? (
              <BillLine label={t("visitCloseout.bill.remaining")} value={formatMoney(after)} strong />
            ) : after < 0 ? (
              <BillLine label={t("visitCloseout.bill.credit")} value={formatMoney(-after)} strong />
            ) : (
              <p className="text-base font-semibold">{t("visitCloseout.bill.settled")}</p>
            )}
          </div>
        </dl>
      }
    >
      {failure && <SectionFailure text={failure} />}
      {bill.due <= 0 && (
        <p className="text-sm font-medium text-emerald-800 dark:text-emerald-300">
          {bill.due < 0 ? t("visitCloseout.pay.nothingOwedCredit", { amount: formatMoney(-bill.due) }) : t("visitCloseout.pay.nothingOwed")}
        </p>
      )}
      <div className="flex flex-col gap-2">
        <p id="close-visit-pay-question" className="text-sm font-medium">
          {t("visitCloseout.pay.question")}
        </p>
        <div role="radiogroup" aria-labelledby="close-visit-pay-question" className="grid gap-2 @min-[40rem]:grid-cols-2">
          {choices.map((choice, index) => (
            <button
              key={choice}
              type="button"
              role="radio"
              aria-checked={payment.choice === choice}
              aria-invalid={index === 0 && !!errors.choice}
              onClick={() => onChange({ choice, advance: false })}
              className={cn(
                "flex flex-col items-start rounded-lg border p-3 text-start outline-none focus-visible:ring-3 focus-visible:ring-ring/50",
                payment.choice === choice ? "border-primary bg-primary/5" : "hover:bg-muted/50",
                errors.choice && "border-destructive",
              )}
            >
              <span className="text-sm font-medium">{choiceLabel[choice].title}</span>
              <span className="text-xs text-muted-foreground">{choiceLabel[choice].sub}</span>
            </button>
          ))}
        </div>
        {/* F2: the "choose one" text is only an error after a save attempt; the no-fee hint stays while unanswered. */}
        {errors.choice ? (
          <p className="text-xs text-destructive">{field("choice")}</p>
        ) : (
          payment.choice === null && !bill.hasFees && <p className="text-xs text-muted-foreground">{t("visitCloseout.pay.optionalHint")}</p>
        )}
      </div>
      {payment.choice === "other" && (
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="close-visit-pay-amount" className="mb-1">
            {t("payments.fields.amount")}
          </Label>
          <MoneyInput
            id="close-visit-pay-amount"
            aria-invalid={!!errors.amount}
            value={payment.otherAmount}
            onChange={(otherAmount) => onChange({ otherAmount, advance: false })}
          />
          {errors.amount && <p className="text-xs text-destructive">{field("amount")}</p>}
        </div>
      )}
      {extra > 0 && (
        <div className="flex flex-col gap-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-800 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-300">
          <p>{t("visitCloseout.pay.over", { extra: formatMoney(extra) })}</p>
          <div className="flex items-center gap-2">
            <Checkbox
              id="close-visit-advance"
              aria-invalid={!!errors.advance}
              checked={payment.advance}
              onCheckedChange={(checked) => onChange({ advance: checked === true })}
            />
            <Label htmlFor="close-visit-advance" className="font-normal">
              {t("visitCloseout.pay.advance")}
            </Label>
          </div>
          {errors.advance && <p className="text-xs text-destructive">{field("advance")}</p>}
        </div>
      )}
      {amount !== null && amount > 0 && (
        <>
          <div className="grid gap-3 @min-[40rem]:grid-cols-2">
            <SelectField
              id="close-visit-pay-method"
              label={t("payments.fields.method")}
              placeholder={t("payments.fields.method")}
              error={null}
              options={methods}
              value={payment.method}
              onValueChange={(method) => onChange({ method })}
            />
            {payment.method !== "cash" && (
              <FormField
                id="close-visit-pay-reference"
                label={t("payments.fields.reference")}
                hint={t("payments.hints.reference")}
                error={field("reference")}
                latin
                maxLength={80}
                value={payment.reference}
                onChange={(event) => onChange({ reference: event.target.value })}
              />
            )}
          </div>
          <Button
            variant="link"
            size="xs"
            className="self-start px-0"
            aria-expanded={moreOpen}
            onClick={() => setMoreOpen((open) => !open)}
          >
            {t("visitCloseout.pay.more")}
            <DisclosureChevron open={moreOpen} />
          </Button>
          {(moreOpen || errors.paidOn || errors.paidTime) && (
            <div className="grid gap-3 @min-[40rem]:grid-cols-2 @min-[55rem]:grid-cols-1 @min-[72rem]:grid-cols-2">
              <DateField
                id="close-visit-pay-date"
                label={t("payments.fields.paidOn")}
                error={field("paidOn")}
                value={payment.paidOn}
                onChange={(paidOn) => onChange({ paidOn })}
              />
              <TimeField
                id="close-visit-pay-time"
                label={t("payments.fields.time")}
                error={field("paidTime")}
                value={payment.paidTime}
                onChange={(paidTime) => onChange({ paidTime })}
              />
              <div className="@min-[40rem]:col-span-2">
                <TextareaField
                  id="close-visit-pay-notes"
                  label={t("payments.fields.notes")}
                  maxLength={1000}
                  rows={2}
                  value={payment.notes}
                  onChange={(event) => onChange({ notes: event.target.value })}
                />
              </div>
            </div>
          )}
        </>
      )}
    </Section>
  );
}

function BillLine({ label, value, strong }: { label: string; value: string; strong?: boolean }) {
  return (
    <div className={cn("flex items-baseline justify-between gap-3", strong && "text-base font-semibold @min-[55rem]:text-xl")}>
      <dt className={strong ? undefined : "text-muted-foreground"}>{label}</dt>
      <dd className="tabular-nums">{value}</dd>
    </div>
  );
}

/** The month of the interface calendar that follows `iso`'s, on the same day or the month's last. */
function addMonth(iso: string, calendar: Calendar): string {
  const parts = fromGregorian(iso, calendar)!;
  const year = parts.month === 12 ? parts.year + 1 : parts.year;
  const month = parts.month === 12 ? 1 : parts.month + 1;
  for (let day = parts.day; day > 0; day--) {
    const next = toGregorian({ year, month, day }, calendar);
    if (next) return next;
  }
  return addDays(iso, 30);
}

/** The Solar Hijri month `iso` is in, for its holidays. */
function solarMonthOf(iso: string): SolarMonth | null {
  const parts = fromGregorian(iso, "persian");
  if (!parts) return null;
  const days: string[] = [];
  for (let day = 1; day <= 31; day++) {
    const date = toGregorian({ year: parts.year, month: parts.month, day }, "persian");
    if (date) days.push(date);
  }
  return { year: parts.year, month: parts.month, days };
}

function NextAppointmentSection({
  loaded,
  next,
  errors,
  failure,
  onChange,
  onDoctorPicked,
}: {
  loaded: Loaded;
  next: CloseoutState["next"];
  errors: CloseoutErrors["next"];
  failure: string | null;
  onChange: (change: Partial<CloseoutState["next"]>) => void;
  onDoctorPicked: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const { calendar } = useCalendar();
  const offline = useSyncStatus().state === "offline";
  const doctors = useAppointmentDoctorOptions(loaded.users);
  const userName = userNameIn(loaded.users);
  const today = localIsoDate(Date.now());
  const date = next.scheduledOn || null;
  const range = useMemo(() => (date ? { from: atLocalTime(date, "00:00"), to: atLocalTime(addDays(date, 1), "00:00") } : null), [date]);
  const dayAppointments = useAppointments(range);
  const solarMonth = useMemo(() => (date && calendar === "persian" ? solarMonthOf(date) : null), [date, calendar]);
  const { events } = useSolarMonthEvents(solarMonth);
  const noon = date ? atLocalTime(date, "12:00") : null;
  const friday = noon !== null && new Date(noon).getDay() === FRIDAY;
  const holiday =
    !friday &&
    date !== null &&
    events.status === "ready" &&
    events.days.some((day) => day.holiday && solarMonth?.days[day.day - 1] === date);
  const doctorId = next.doctorId === NO_DOCTOR ? null : next.doctorId;
  const doctorName = doctorId ? (userName(doctorId) ?? t("treatments.performedByUnknown")) : "";
  const shown = (dayAppointments ?? []).filter((appointment) => !doctorId || appointment.doctorId === doctorId);
  const clash =
    date && /^\d{2}:\d{2}$/.test(next.scheduledTime)
      ? shown.find((appointment) => localTimeOfDay(appointment.scheduledAt) === next.scheduledTime)
      : undefined;
  const now = Date.now();
  const future = loaded.appointments.find((appointment) => appointment.scheduledAt > now && appointment.id !== loaded.visit?.id);
  const field = (key: keyof CloseoutErrors["next"]) => (errors[key] ? t(errors[key] as "visitCloseout.next.timeRequired") : null);
  const quick = [
    { label: t("visitCloseout.next.in1w"), value: addDays(today, WEEK) },
    { label: t("visitCloseout.next.in2w"), value: addDays(today, TWO_WEEKS) },
    { label: t("visitCloseout.next.in1m"), value: addMonth(today, calendar) },
  ];

  return (
    <Section
      title={t("visitCloseout.next.title")}
      guide={t("guide.closeVisit.next")}
      note={t("visitCloseout.next.note")}
      aside={
        <div className="flex flex-col gap-2 rounded-lg border p-3 text-sm">
          {date ? (
            <>
              <p className="font-medium">
                {doctorId
                  ? t("visitCloseout.day.title", { doctor: doctorName, date: formatDate(noon!, { dateStyle: "full" }) })
                  : t("visitCloseout.day.allTitle", { date: formatDate(noon!, { dateStyle: "full" }) })}
              </p>
              {shown.length === 0 ? (
                <p className="text-muted-foreground">
                  {doctorId ? t("visitCloseout.day.empty", { doctor: doctorName }) : t("visitCloseout.day.emptyAll")}
                </p>
              ) : (
                <ul className="flex flex-col divide-y">
                  {shown.map((appointment) => (
                    <li
                      key={appointment.id}
                      className={cn("flex flex-wrap items-center gap-2 py-1", clash?.id === appointment.id && "text-amber-800 dark:text-amber-300")}
                    >
                      <span className="tabular-nums">{formatDate(appointment.scheduledAt, { timeStyle: "short" })}</span>
                      <span dir="auto" className="min-w-0 flex-1 truncate">
                        {appointment.patientName || t("treatments.unknown")}
                        {!doctorId && appointment.doctorId && ` · ${userName(appointment.doctorId) ?? t("treatments.performedByUnknown")}`}
                      </span>
                      <SyncBadge state={appointment.syncState} />
                      {appointment.status === "done" && <DoneBadge />}
                    </li>
                  ))}
                </ul>
              )}
              {offline && <p className="text-xs text-muted-foreground">{t("visitCloseout.day.offline")}</p>}
            </>
          ) : (
            <p className="text-muted-foreground">{t("visitCloseout.day.pick")}</p>
          )}
        </div>
      }
    >
      {failure && <SectionFailure text={failure} />}
      {future && (
        <p className="flex items-start gap-1.5 text-sm text-amber-800 dark:text-amber-300">
          <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" />
          {t("visitCloseout.next.hasFuture", { when: formatDate(future.scheduledAt, { dateStyle: "full", timeStyle: "short" }) })}
        </p>
      )}
      <div role="group" aria-label={t("visitCloseout.next.quickGroup")} className="flex flex-wrap gap-2">
        {quick.map((option) => (
          <Button
            key={option.label}
            variant={next.scheduledOn === option.value ? "secondary" : "outline"}
            size="sm"
            aria-pressed={next.scheduledOn === option.value}
            onClick={() => onChange({ scheduledOn: option.value })}
          >
            {option.label}
          </Button>
        ))}
      </div>
      <div className="flex flex-col gap-1">
        <DateField
          id="close-visit-next-date"
          label={t("appointments.fields.date")}
          error={field("scheduledOn")}
          value={next.scheduledOn}
          onChange={(scheduledOn) => onChange({ scheduledOn })}
          clearable
          min={today}
        />
        {noon !== null && <p className="text-xs text-muted-foreground">{formatDate(noon, { weekday: "long" })}</p>}
        {(friday || holiday) && (
          <p className="text-xs text-amber-800 dark:text-amber-300">{friday ? t("visitCloseout.next.friday") : t("visitCloseout.next.holiday")}</p>
        )}
      </div>
      <div className="grid gap-3 @min-[40rem]:grid-cols-2">
        <div className="flex flex-col gap-1">
          <TimeField
            id="close-visit-next-time"
            label={t("appointments.fields.time")}
            error={field("scheduledTime")}
            value={next.scheduledTime}
            onChange={(scheduledTime) => onChange({ scheduledTime })}
          />
          {clash && (
            <p className="text-xs text-amber-800 dark:text-amber-300">
              {t("visitCloseout.next.clash", {
                doctor: clash.doctorId ? (userName(clash.doctorId) ?? t("treatments.performedByUnknown")) : t("appointments.noDoctor"),
                time: formatDate(clash.scheduledAt, { timeStyle: "short" }),
              })}
            </p>
          )}
        </div>
        <SelectField
          id="close-visit-next-doctor"
          label={t("appointments.fields.doctor")}
          placeholder={t("appointments.noDoctor")}
          error={null}
          options={doctors}
          value={next.doctorId}
          onValueChange={(value) => {
            onDoctorPicked();
            onChange({ doctorId: value });
          }}
        />
      </div>
    </Section>
  );
}

/** The patient page's way into closing a visit (FR-29: the visit's appointment is found on opening). */
export function CloseVisitLink({ patientId, primary }: { patientId: string; primary: boolean }) {
  const { t } = useTranslation();
  return (
    <Button asChild variant={primary ? "default" : "outline"} data-guide={t("guide.patient.closeVisit")}>
      <Link to="/patients/$patientId/close-visit" params={{ patientId }} search={{ from: "patient" }}>
        <ClipboardCheckIcon data-icon="inline-start" />
        {t("visitCloseout.title")}
      </Link>
    </Button>
  );
}
