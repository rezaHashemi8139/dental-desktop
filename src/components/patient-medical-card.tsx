import { useId, useLayoutEffect, useRef, useState } from "react";
import {
  CloudAlertIcon,
  CloudUploadIcon,
  InfoIcon,
  PencilIcon,
  PlusIcon,
  ShieldAlertIcon,
  StethoscopeIcon,
  TextIcon,
  Trash2Icon,
  TriangleAlertIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { useLanguage } from "@/i18n/use-language";
import type { AlertSeverity, MedicalAlert } from "@/lib/medical-alerts";
import { chipsFitBesideTitle, fitChips, mayShortenTitle, type ChipFit } from "@/lib/patient-page";
import { cn } from "@/lib/utils";
import { CollapsibleBody, DisclosureChevron } from "@/components/patient-parts";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";

/**
 * The patient page's medical card (D-027, D-035, D-038): one header row with the title, the alerts as a closed
 * row of chips that opens to every alert, the blood type and "new alert". Every value from the data is rendered
 * as React text or a plain string attribute, never as markup (SEC-F-017).
 */

/**
 * How each severity looks: its icon, the badge of its row, the edge of its row and its chip when closed.
 * Critical uses red-800 on red-100 (red-200 on red-950 in dark), not the destructive badge, whose text is under
 * 4.5:1 on the critical row (AC-108).
 */
const SEVERITY_STYLES: Record<AlertSeverity, { icon: LucideIcon; badgeClass: string; edge: string; row?: string; chip: string }> = {
  critical: {
    icon: ShieldAlertIcon,
    badgeClass: "bg-red-100 text-red-800 dark:bg-red-950/60 dark:text-red-200",
    edge: "border-s-destructive",
    row: "bg-red-50 dark:bg-red-950/40",
    // As legible as the critical strip was (D-036, AC-108): 14 px semibold.
    chip:
      "h-auto min-h-6 items-start whitespace-normal bg-red-100 py-0.5 text-sm/5 font-semibold text-red-800 dark:bg-red-950/60 dark:text-red-200 [&>svg]:mt-[3px] [&>svg]:size-3.5!",
  },
  warning: {
    icon: TriangleAlertIcon,
    badgeClass: "bg-amber-100 text-amber-900 dark:bg-amber-950/60 dark:text-amber-200",
    edge: "border-s-amber-500",
    chip: "bg-amber-100 text-amber-900 dark:bg-amber-950/60 dark:text-amber-200",
  },
  // The blue of the "info" Alert (src/components/ui/alert.tsx).
  info: {
    icon: InfoIcon,
    badgeClass: "bg-sky-100 text-sky-900 dark:bg-sky-950/60 dark:text-sky-200",
    edge: "border-s-sky-500",
    chip: "bg-sky-100 text-sky-900 dark:bg-sky-950/60 dark:text-sky-200",
  },
};

/** A chip whose title is never shortened wraps inside itself instead; the others end in "…" at their cap. */
const FULL_TITLE_CHIP = "h-auto min-h-5 items-start whitespace-normal [&>svg]:mt-0.5";
/**
 * Where the header's parts sit: one row (title, chips, blood type, "new alert") when the page is two columns wide and
 * the room between the title and the buttons keeps the chips a thin row; otherwise the chips get the card's full
 * width on a row of their own under the title, as at 800 px (BUG-002, D-031).
 */
const HEADER_LAYOUT = {
  row: {
    grid: "grid-cols-[auto_minmax(0,1fr)_auto]",
    chips: "col-start-2 row-start-1 mt-0.5",
    empty: "col-start-2 row-start-1 mt-2",
    actions: "col-start-3",
  },
  stacked: {
    grid: "grid-cols-[minmax(0,1fr)_auto]",
    chips: "col-span-2 col-start-1 row-start-2 -mx-2",
    empty: "col-span-2 col-start-1 row-start-2",
    actions: "col-start-2",
  },
};

const SHORTENED_CHIP_CAP: Record<AlertSeverity, string> = {
  critical: "",
  warning: "max-w-[min(20rem,100%)]",
  info: "max-w-[min(16rem,100%)]",
};

export function PatientMedicalCard({
  alerts,
  notes,
  bloodType,
  wide,
  open,
  canChange,
  onToggle,
  onAdd,
  onEdit,
  onRemove,
}: {
  alerts: MedicalAlert[];
  notes: string;
  /** The blood type's symbol, or null when not recorded. */
  bloodType: string | null;
  /** The page is two columns wide: the header is one row, open alerts flow in columns, the explanation goes on top. */
  wide: boolean;
  open: boolean;
  /** Whether the role may add, edit and remove alerts. */
  canChange: boolean;
  onToggle: () => void;
  onAdd: () => void;
  onEdit: (alert: MedicalAlert) => void;
  onRemove: (alert: MedicalAlert) => void;
}) {
  const { t } = useTranslation();
  const bodyId = useId();
  const critical = alerts.some((alert) => alert.severity === "critical");
  const hasToggle = alerts.length > 0 || notes !== "";
  const description = <p className="text-xs/5 text-muted-foreground">{t("patients.alerts.description")}</p>;
  const chipsBeside = useChipsBesideTitle();
  const layout = wide && chipsBeside.fits ? HEADER_LAYOUT.row : HEADER_LAYOUT.stacked;

  return (
    <Card
      className={cn("[--card-spacing:--spacing(2)]", critical && "ring-2 ring-destructive/55")}
      data-guide={t("guide.patient.alerts")}
      data-guide-title={t("patients.alerts.title")}
    >
      <CardContent className="flex flex-col">
        <div ref={chipsBeside.headerRef} className={cn("grid items-start gap-x-3 gap-y-2", layout.grid)}>
          {/* Title and buttons keep their own width in both layouts, so measuring them never flips the layout back. */}
          <h3
            ref={chipsBeside.titleRef}
            className="col-start-1 row-start-1 flex min-h-9 items-center gap-2 justify-self-start text-base font-medium whitespace-nowrap"
          >
            <ShieldAlertIcon className={cn("size-5", critical ? "text-destructive" : "text-muted-foreground")} />
            {t("patients.alerts.title")}
          </h3>
          {hasToggle ? (
            <button
              type="button"
              aria-expanded={open}
              aria-controls={bodyId}
              onClick={onToggle}
              className={cn(
                "relative flex min-h-8 min-w-0 items-start gap-2 rounded-lg border border-transparent px-2 py-[5px] text-start text-sm outline-none hover:bg-muted focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50",
                layout.chips,
              )}
            >
              {open ? (
                <span className="text-sm/5 font-medium text-muted-foreground">{t("patients.alerts.collapse")}</span>
              ) : (
                <AlertChips alerts={alerts} hasNotes={notes !== ""} />
              )}
              <DisclosureChevron open={open} className="ms-auto mt-0.5" />
            </button>
          ) : (
            <p className={cn("text-sm/5 text-muted-foreground", layout.empty)}>
              {t("patients.alerts.empty")}
            </p>
          )}
          <div
            ref={chipsBeside.actionsRef}
            className={cn("row-start-1 flex flex-wrap items-center justify-end gap-2", layout.actions)}
          >
            {/* Its own labelled box, never a chip (AC-109). */}
            <dl className="inline-flex h-9 items-center gap-2 rounded-lg border px-3">
              <dt className="text-xs text-muted-foreground">{t("patients.fields.bloodType")}</dt>
              {bloodType ? (
                <dd dir="ltr" className="text-base font-semibold">
                  {bloodType}
                </dd>
              ) : (
                <dd className="text-sm text-muted-foreground">{t("patients.notGiven")}</dd>
              )}
            </dl>
            {canChange && (
              <Button variant="outline" onClick={onAdd} data-guide={t("guide.patient.addAlert")}>
                <PlusIcon data-icon="inline-start" />
                {t("patients.alerts.add")}
              </Button>
            )}
          </div>
        </div>
        {hasToggle && (
          <CollapsibleBody id={bodyId} open={open}>
            <div className="flex flex-col gap-2 pt-2">
              {wide && description}
              <div className={cn("flex flex-col gap-2", wide && "grid grid-cols-[repeat(auto-fill,minmax(22rem,1fr))]")}>
                {alerts.length === 0 ? (
                  <p className="text-sm text-muted-foreground">{t("patients.alerts.empty")}</p>
                ) : (
                  // Read row by row in the alerts' order (AC-90); `contents` keeps it a list.
                  <ul role="list" className={wide ? "contents" : "flex flex-col gap-2"}>
                    {alerts.map((alert) => (
                      <MedicalAlertRow
                        key={alert.entryId}
                        alert={alert}
                        canChange={canChange}
                        onEdit={() => onEdit(alert)}
                        onRemove={() => onRemove(alert)}
                      />
                    ))}
                  </ul>
                )}
                {notes && (
                  // Read when reached, not announced on opening: the component's default role is "alert" (SEC N-2).
                  <Alert role="note">
                    <StethoscopeIcon />
                    <AlertTitle>{t("patients.fields.medicalNotes")}</AlertTitle>
                    <AlertDescription dir="auto" className="whitespace-pre-wrap text-foreground">
                      {notes}
                    </AlertDescription>
                  </Alert>
                )}
              </div>
              {!wide && description}
            </div>
          </CollapsibleBody>
        )}
      </CardContent>
    </Card>
  );
}

/** Whether the closed alerts fit beside the medical card's title and buttons, measured on the refs it returns. */
function useChipsBesideTitle() {
  const headerRef = useRef<HTMLDivElement>(null);
  const titleRef = useRef<HTMLHeadingElement>(null);
  const actionsRef = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(true);

  useLayoutEffect(() => {
    const header = headerRef.current;
    const title = titleRef.current;
    const actions = actionsRef.current;
    if (!header || !title || !actions) return;
    const measure = () =>
      setFits(
        chipsFitBesideTitle(
          {
            header: header.clientWidth,
            title: title.getBoundingClientRect().width,
            actions: actions.getBoundingClientRect().width,
            gap: parseFloat(getComputedStyle(header).columnGap) || 0,
          },
          parseFloat(getComputedStyle(document.documentElement).fontSize),
        ),
      );
    measure();
    // The card's width changes with the window; the title's and buttons' with the language and the font.
    const observer = new ResizeObserver(measure);
    for (const element of [header, title, actions]) observer.observe(element);
    return () => observer.disconnect();
  }, []);

  return { headerRef, titleRef, actionsRef, fits };
}

/**
 * The closed alerts row (AC-94..AC-102, AC-110): one chip per alert, critical first and never shortened or folded;
 * when the row is full the notes badge shrinks to its icon (keeping its name and tooltip), then info chips fold
 * into "+N" (D-044). The fit is computed from
 * widths measured on a hidden copy of the chips that React rendered (DEV-009, SEC-F-017).
 */
function AlertChips({ alerts, hasNotes }: { alerts: MedicalAlert[]; hasNotes: boolean }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const rowRef = useRef<HTMLSpanElement>(null);
  const sizerRef = useRef<HTMLSpanElement>(null);
  const kept = alerts.filter((alert) => alert.severity !== "info");
  const infos = alerts.filter((alert) => alert.severity === "info");
  const criticalCount = alerts.filter((alert) => alert.severity === "critical").length;
  const [fit, setFit] = useState<ChipFit>({ shownInfo: infos.length, notesCompact: false });

  useLayoutEffect(() => {
    const row = rowRef.current;
    const sizer = sizerRef.current;
    if (!row || !sizer) return;
    const widths = (part: string) =>
      [...sizer.querySelectorAll<HTMLElement>(`[data-fit="${part}"]`)].map((element) => element.getBoundingClientRect().width);
    const measure = () => {
      const next = fitChips({
        fixed: widths("kept"),
        info: widths("info"),
        more: widths("more")[0] ?? 0,
        notesFull: widths("notes")[0] ?? 0,
        notesCompact: widths("notes-icon")[0] ?? 0,
        available: row.getBoundingClientRect().width,
        gap: parseFloat(getComputedStyle(row).columnGap) || 0,
      });
      setFit((current) =>
        current.shownInfo === next.shownInfo && current.notesCompact === next.notesCompact ? current : next,
      );
    };
    measure();
    // The row's width changes with the window; the chips' widths with the font once it has loaded.
    const observer = new ResizeObserver(measure);
    observer.observe(row);
    observer.observe(sizer);
    return () => observer.disconnect();
  }, [alerts, hasNotes, language.code]);

  const formatNumber = (value: number) => value.toLocaleString(language.code);
  const folded = infos.slice(fit.shownInfo);
  const notesLabel = t("patients.fields.medicalNotes");
  const moreLabel = t("patients.alerts.moreInfo", { count: formatNumber(folded.length) });
  const more = (count: number, title?: string) => (
    <Badge variant="secondary" title={title}>
      <span aria-hidden>+{formatNumber(count)}</span>
      <span className="sr-only">{t("patients.alerts.moreInfo", { count: formatNumber(count) })}</span>
    </Badge>
  );
  const notesBadge = (compact: boolean) => (
    <Badge variant="outline" title={notesLabel}>
      <StethoscopeIcon />
      <span className={compact ? "sr-only" : undefined}>{notesLabel}</span>
    </Badge>
  );

  return (
    <>
      <span ref={rowRef} className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-1">
        {/* The accessible name starts with the critical alerts (AC-110). */}
        {criticalCount > 0 && (
          <span className="sr-only">{t("patients.alerts.criticalCount", { count: formatNumber(criticalCount) })}: </span>
        )}
        {alerts.length === 0 && <span className="text-sm/5 text-muted-foreground">{t("patients.alerts.empty")}</span>}
        {kept.map((alert) => (
          <AlertChip key={alert.entryId} alert={alert} />
        ))}
        {infos.slice(0, fit.shownInfo).map((alert) => (
          <AlertChip key={alert.entryId} alert={alert} />
        ))}
        {folded.length > 0 &&
          more(folded.length, `${moreLabel}: ${folded.map((alert) => alert.title).join(t("roles.editor.listSeparator"))}`)}
        {hasNotes && notesBadge(fit.notesCompact)}
      </span>
      {/* Every part once, unconstrained, to measure; never shown, never read aloud. */}
      <span
        ref={sizerRef}
        aria-hidden
        inert
        className="pointer-events-none invisible absolute start-0 top-0 flex w-max items-start gap-x-1.5"
      >
        {kept.map((alert) => (
          <AlertChip key={alert.entryId} alert={alert} fitPart="kept" />
        ))}
        {infos.map((alert) => (
          <AlertChip key={alert.entryId} alert={alert} fitPart="info" />
        ))}
        {infos.length > 0 && <span data-fit="more">{more(infos.length)}</span>}
        {hasNotes && <span data-fit="notes">{notesBadge(false)}</span>}
        {hasNotes && <span data-fit="notes-icon">{notesBadge(true)}</span>}
      </span>
    </>
  );
}

/**
 * One closed alert: its severity icon (the severity is never colour alone, AC-6), its title, and its markers.
 * `full` never shortens the title (the close-visit page, AC-8).
 */
export function AlertChip({ alert, fitPart, full }: { alert: MedicalAlert; fitPart?: "kept" | "info"; full?: boolean }) {
  const { t } = useTranslation();
  const style = SEVERITY_STYLES[alert.severity];
  const separator = t("roles.editor.listSeparator");
  const severity = t(`patients.alerts.severities.${alert.severity}`);
  const shortened = !full && mayShortenTitle(alert.severity, alert.title);
  const sync =
    alert.syncState === "rejected"
      ? t("patients.sync.rejected")
      : alert.syncState === "synced"
        ? null
        : t("patients.sync.waiting");
  const hasDetails = alert.details !== "";
  const SyncIcon = alert.syncState === "rejected" ? CloudAlertIcon : CloudUploadIcon;
  const tooltip = [`${severity}: ${alert.title}`, sync, hasDetails ? t("patients.alerts.hasDetails") : null]
    .filter(Boolean)
    .join(separator);
  return (
    <Badge
      variant="secondary"
      data-fit={fitPart}
      title={tooltip}
      className={cn(
        // Icons keep their size when a long title wraps.
        "max-w-full min-w-0 [&>svg]:shrink-0",
        style.chip,
        shortened ? SHORTENED_CHIP_CAP[alert.severity] : FULL_TITLE_CHIP,
        alert.syncState === "rejected" && "border-destructive",
      )}
    >
      <style.icon />
      <span className="sr-only">{severity}: </span>
      <span dir="auto" className={cn("min-w-0", shortened ? "truncate" : "[overflow-wrap:anywhere]")}>
        {alert.title}
      </span>
      {sync && (
        <>
          <SyncIcon className={cn(alert.syncState === "rejected" ? "text-destructive" : "opacity-80")} />
          <span className="sr-only">
            {separator}
            {sync}
          </span>
        </>
      )}
      {hasDetails && (
        <>
          <TextIcon className="opacity-80" />
          <span className="sr-only">
            {separator}
            {t("patients.alerts.hasDetails")}
          </span>
        </>
      )}
      <span className="sr-only">{separator}</span>
    </Badge>
  );
}

/** An open alert: every part of it, and its edit and remove when the role may change alerts. */
function MedicalAlertRow({
  alert,
  canChange,
  onEdit,
  onRemove,
}: {
  alert: MedicalAlert;
  canChange: boolean;
  onEdit: () => void;
  onRemove: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const style = SEVERITY_STYLES[alert.severity];
  const recordedOn = formatDate(alert.recordedAt, { dateStyle: "medium" });
  return (
    <li className={cn("flex items-start gap-3 rounded-lg border border-s-4 px-3 py-2.5 text-sm", style.edge, style.row)}>
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
          <Badge variant="secondary" className={style.badgeClass}>
            {t(`patients.alerts.severities.${alert.severity}`)}
          </Badge>
          <Badge variant="outline">{t(`patients.alerts.categories.${alert.category}`)}</Badge>
          <span dir="auto" className={cn("[overflow-wrap:anywhere]", alert.severity === "critical" ? "font-semibold" : "font-medium")}>
            {alert.title}
          </span>
          <SyncBadge state={alert.syncState} />
        </div>
        {alert.details && (
          // Long details scroll inside five lines, so the alerts after them keep their place.
          <p
            dir="auto"
            className="max-h-[calc(1.7em*5)] overflow-y-auto leading-[1.7] whitespace-pre-wrap text-foreground/80 [overflow-wrap:anywhere]"
          >
            {alert.details}
          </p>
        )}
      </div>
      <div className="flex shrink-0 flex-col items-center gap-0.5">
        {canChange && (
          <div className="flex gap-3">
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={t("patients.alerts.editNamed", { title: alert.title })}
              title={t("patients.alerts.edit")}
              onClick={onEdit}
            >
              <PencilIcon />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              className="text-destructive"
              aria-label={t("patients.alerts.removeNamed", { title: alert.title })}
              title={t("patients.alerts.remove")}
              onClick={onRemove}
            >
              <Trash2Icon />
            </Button>
          </div>
        )}
        {/* When only: who and where it was recorded is for the admin panel. */}
        <span
          title={t("patients.alerts.recordedOn", { date: recordedOn })}
          className="text-xs whitespace-nowrap text-muted-foreground"
        >
          {recordedOn}
        </span>
      </div>
    </li>
  );
}
