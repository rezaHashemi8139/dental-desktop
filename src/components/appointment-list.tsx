import { useState } from "react";
import { Link } from "@tanstack/react-router";
import { LoaderCircleIcon, PencilIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { deleteAppointment, type Appointment } from "@/lib/appointments";
import type { LocalUser } from "@/lib/patients";
import { AppointmentDialog } from "@/components/appointment-dialog";
import { userNameIn } from "@/components/patient-parts";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** What is open over the list. */
type Open = { kind: "edit" | "cancel"; appointment: Appointment };

/**
 * Appointments, earliest first, each with its doctor and who booked it, to change
 * or cancel. "day": the appointments of one day, by time and patient (the home
 * page); "patient": one patient's, by date and time (the patient page).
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
  const formatDate = useFormatDate();
  const userName = userNameIn(users);
  const [open, setOpen] = useState<Open | null>(null);
  const close = () => setOpen(null);
  const patientName = (appointment: Appointment) => appointment.patientName || t("treatments.unknown");
  const when = (appointment: Appointment) =>
    formatDate(appointment.scheduledAt, view === "day" ? { timeStyle: "short" } : { dateStyle: "full", timeStyle: "short" });

  return (
    <>
      <ul className="flex flex-col divide-y rounded-lg border">
        {appointments.map((appointment) => {
          const doctor = appointment.doctorId ? userName(appointment.doctorId) : null;
          return (
            <li key={appointment.id} className="flex items-start gap-3 p-3 text-sm">
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium tabular-nums">{when(appointment)}</span>
                  {view === "day" && (
                    <Link
                      to="/patients/$patientId"
                      params={{ patientId: appointment.patientId }}
                      className="font-medium underline-offset-4 hover:underline"
                    >
                      {patientName(appointment)}
                    </Link>
                  )}
                  <SyncBadge state={appointment.syncState} />
                </div>
                <div className="text-xs text-muted-foreground">
                  {t("appointments.doctor", {
                    name: appointment.doctorId ? (doctor ?? t("treatments.performedByUnknown")) : t("appointments.noDoctor"),
                  })}
                  {" · "}
                  {t("treatments.recordedBy", {
                    name: (appointment.recordedBy && userName(appointment.recordedBy)) || t("treatments.unknown"),
                  })}
                </div>
              </div>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("appointments.edit")}
                title={t("appointments.edit")}
                onClick={() => setOpen({ kind: "edit", appointment })}
              >
                <PencilIcon />
              </Button>
              <Button
                variant="ghost"
                size="icon-sm"
                className="text-destructive"
                aria-label={t("appointments.cancel")}
                title={t("appointments.cancel")}
                onClick={() => setOpen({ kind: "cancel", appointment })}
              >
                <XIcon />
              </Button>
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
            {cancelling ? <LoaderCircleIcon className="animate-spin" /> : <XIcon data-icon="inline-start" />}
            {cancelling ? t("appointments.cancelDialog.working") : t("appointments.cancelDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
