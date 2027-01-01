import { useState } from "react";
import { Link } from "@tanstack/react-router";
import { CalendarXIcon, ClipboardCheckIcon, LoaderCircleIcon, PencilIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, canAny, useSession } from "@/auth/store";
import { localIsoDate, useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { deleteAppointment, type Appointment } from "@/lib/appointments";
import type { LocalUser } from "@/lib/patients";
import { AppointmentDialog } from "@/components/appointment-dialog";
import { DoneBadge } from "@/components/appointment-fields";
import { PatientHealthTooltip } from "@/components/patient-health-tooltip";
import { userNameIn } from "@/components/patient-parts";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

/** What is open over the list. */
type Open = { kind: "edit" | "cancel"; appointment: Appointment };

/**
 * Appointments, earliest first, to change or cancel as the role allows. "day": the appointments of
 * one day, by patient and time only, the patient's blood type and alerts in a
 * tooltip over their name (the home page); "patient": one patient's, by
 * date and time, each with its doctor and who booked it (the patient page). A done appointment shows its
 * marker; in the day view, today's and earlier appointments offer closing the visit (src/pages/close-visit-page.tsx).
 */
export function AppointmentList({
  appointments,
  users,
  view,
}: {
  appointments: Appointment[];
  /** Everyone known here: whose names appointments show, and the doctors to pick. */
  users: LocalUser[];
  view: "day" | "patient";
}) {
  const { t } = useTranslation();
  const session = useSession();
  const formatDate = useFormatDate();
  const userName = userNameIn(users);
  // The day view lists many appointments in a narrow card: one short line each, patient and time only.
  const compact = view === "day";
  const buttonSize = compact ? "icon-xs" : "icon-sm";
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => setOpen(null);
  const patientName = (appointment: Appointment) => appointment.patientName || t("treatments.unknown");
  // The day view is for one picked day: the time only.
  const when = (appointment: Appointment) =>
    formatDate(appointment.scheduledAt, compact ? { timeStyle: "short" } : { dateStyle: "full", timeStyle: "short" });
  const today = localIsoDate(Date.now());
  const canCloseVisit = compact && canAny(session, ["treatments.create", "finance.record", "appointments.create"]);

  return (
    <>
      <ul className="flex flex-col divide-y rounded-lg border">
        {appointments.map((appointment) => {
          const doctor = appointment.doctorId ? userName(appointment.doctorId) : null;
          return (
            <li
              key={appointment.id}
              className={cn("flex gap-3 text-sm", compact ? "items-center px-3 py-0.5" : "items-start px-3 py-2")}
            >
              {compact ? (
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <PatientHealthTooltip patientId={appointment.patientId}>
                    <Link
                      to="/patients/$patientId"
                      params={{ patientId: appointment.patientId }}
                      className="truncate font-medium underline-offset-4 hover:underline"
                    >
                      {patientName(appointment)}
                    </Link>
                  </PatientHealthTooltip>
                  <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{when(appointment)}</span>
                  <SyncBadge state={appointment.syncState} />
                  {appointment.status === "done" && <DoneBadge />}
                </div>
              ) : (
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[13px]/5.5 font-medium tabular-nums">{when(appointment)}</span>
                    <SyncBadge state={appointment.syncState} />
                    {appointment.status === "done" && <DoneBadge />}
                  </div>
                  <div className="text-xs/5 text-muted-foreground">
                    {t("appointments.doctor", {
                      name: appointment.doctorId ? (doctor ?? t("treatments.performedByUnknown")) : t("appointments.noDoctor"),
                    })}
                    {" · "}
                    {t("treatments.recordedBy", {
                      name: (appointment.recordedBy && userName(appointment.recordedBy)) || t("treatments.unknown"),
                    })}
                  </div>
                </div>
              )}
              {canCloseVisit && localIsoDate(appointment.scheduledAt) <= today && (
                <CloseVisitButton appointment={appointment} patientName={patientName(appointment)} />
              )}
              {can(session, "appointments.edit") && (
                <Button
                  variant="ghost"
                  size={buttonSize}
                  aria-label={t("appointments.edit")}
                  title={t("appointments.edit")}
                  onClick={() => setOpen({ kind: "edit", appointment })}
                >
                  <PencilIcon />
                </Button>
              )}
              {can(session, "appointments.cancel") && (
                <Button
                  variant="ghost"
                  size={buttonSize}
                  className="text-destructive"
                  aria-label={t("appointments.cancel")}
                  title={t("appointments.cancel")}
                  onClick={() => setOpen({ kind: "cancel", appointment })}
                >
                  <CalendarXIcon />
                </Button>
              )}
            </li>
          );
        })}
      </ul>

      <AppointmentDialog
        open={open?.kind === "edit"}
        onOpenChange={(next) => !next && close()}
        patientId={open?.appointment.patientId ?? ""}
        patientName={open ? patientName(open.appointment) : ""}
        appointment={open?.appointment}
        users={users}
        onSaved={close}
      />
      <CancelAppointmentDialog
        appointment={open?.kind === "cancel" ? open.appointment : null}
        description={open ? `${patientName(open.appointment)} · ${formatDate(open.appointment.scheduledAt, { dateStyle: "full", timeStyle: "short" })}` : ""}
        onClose={close}
      />
    </>
  );
}

/** Opens the close-visit page from a home row, to come back to the same day (F5). */
function CloseVisitButton({ appointment, patientName }: { appointment: Appointment; patientName: string }) {
  const { t } = useTranslation();
  const label = t("appointments.closeVisit", { name: patientName });
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          asChild
          variant="outline"
          size="icon-xs"
          aria-label={label}
          data-guide={t("guide.home.closeVisit")}
          data-guide-title={t("visitCloseout.title")}
        >
          <Link
            to="/patients/$patientId/close-visit"
            params={{ patientId: appointment.patientId }}
            search={{ appointment: appointment.id, from: "home", day: localIsoDate(appointment.scheduledAt) }}
          >
            <ClipboardCheckIcon />
          </Link>
        </Button>
      </TooltipTrigger>
      <TooltipContent>{t("visitCloseout.title")}</TooltipContent>
    </Tooltip>
  );
}

function CancelAppointmentDialog({
  appointment,
  description,
  onClose,
}: {
  appointment: Appointment | null;
  description: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [cancelling, setCancelling] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function confirm() {
    if (!appointment) return;
    setCancelling(true);
    setError(null);
    try {
      await deleteAppointment(appointment.id);
      onClose();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setCancelling(false);
    }
  }

  return (
    <Dialog
      open={appointment !== null}
      onOpenChange={(next) => {
        if (next || cancelling) return;
        setError(null);
        onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("appointments.cancelDialog.title")}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={cancelling}>
            {t("appointments.cancelDialog.keep")}
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={cancelling}>
            {cancelling ? <LoaderCircleIcon className="animate-spin" /> : <CalendarXIcon data-icon="inline-start" />}
            {cancelling ? t("appointments.cancelDialog.working") : t("appointments.cancelDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
