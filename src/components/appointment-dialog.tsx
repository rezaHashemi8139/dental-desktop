import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { appointmentSchema, type AppointmentValues } from "@/auth/schemas";
import { atLocalTime, localIsoDate, localTimeOfDay } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { saveAppointment, type Appointment } from "@/lib/appointments";
import { fieldError } from "@/lib/form";
import type { LocalUser } from "@/lib/patients";
import { DateField } from "@/components/date-field";
import { SelectField } from "@/components/select-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

/** The doctor option that leaves the appointment without one (a select item cannot be ""). */
const NO_DOCTOR = "none";
const HOUR_MS = 3_600_000;

/**
 * Books an appointment for a patient in this clinic, or changes one
 * (`appointment`): its day, time and, optionally, the doctor who sees the patient.
 * Saved on this computer first and synced by Rust with the clinic's other computers.
 */
export function AppointmentDialog({
  open,
  onOpenChange,
  patientId,
  patientName,
  appointment,
  users,
  defaultDoctor,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patientId: string;
  patientName: string;
  appointment?: Appointment;
  /** Everyone known here: the doctors among them can be picked. */
  users: LocalUser[];
  /** Picked for a new appointment: the user logged in if a doctor; "" or omitted leaves it without one. */
  defaultDoctor?: string;
  onSaved: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        {/* A new form each time the dialog opens, so a new one starts at the next hour. */}
        {open && (
          <AppointmentForm
            patientId={patientId}
            patientName={patientName}
            appointment={appointment}
            users={users}
            defaultDoctor={defaultDoctor}
            onSaved={onSaved}
            onCancel={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function AppointmentForm({
  patientId,
  patientName,
  appointment,
  users,
  defaultDoctor,
  onSaved,
  onCancel,
}: {
  patientId: string;
  patientName: string;
  appointment?: Appointment;
  users: LocalUser[];
  defaultDoctor?: string;
  onSaved: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [nextHour] = useState(() => Math.ceil(Date.now() / HOUR_MS) * HOUR_MS);
  const scheduledAt = appointment?.scheduledAt ?? nextHour;
  const {
    register,
    handleSubmit,
    control,
    formState: { errors, isSubmitting },
  } = useForm<AppointmentValues>({
    resolver: zodResolver(appointmentSchema),
    defaultValues: {
      scheduledOn: localIsoDate(scheduledAt),
      scheduledTime: localTimeOfDay(scheduledAt),
      doctorId: (appointment ? appointment.doctorId : defaultDoctor) || NO_DOCTOR,
    },
  });

  async function submit(values: AppointmentValues) {
    setError(null);
    try {
      await saveAppointment(
        {
          patientId,
          doctorId: values.doctorId === NO_DOCTOR ? null : values.doctorId,
          scheduledAt: atLocalTime(values.scheduledOn!, values.scheduledTime),
        },
        appointment?.id,
      );
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  // The doctors, plus whoever the appointment already names (no longer a doctor, or not known here).
  const name = (user: LocalUser) => user.fullName || user.username;
  const doctors = [{ value: NO_DOCTOR, label: t("appointments.noDoctor") }];
  doctors.push(...users.filter((user) => user.isDoctor).map((user) => ({ value: user.id, label: name(user) })));
  const named = appointment?.doctorId;
  if (named && !doctors.some((doctor) => doctor.value === named)) {
    const user = users.find((candidate) => candidate.id === named);
    doctors.push({ value: named, label: user ? name(user) : t("treatments.performedByUnknown") });
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{appointment ? t("appointments.dialog.editTitle") : t("appointments.dialog.addTitle")}</DialogTitle>
        <DialogDescription>{patientName}</DialogDescription>
      </DialogHeader>

      <Controller
        control={control}
        name="scheduledOn"
        render={({ field, fieldState }) => (
          <DateField
            id="appointment-date"
            label={t("appointments.fields.date")}
            error={fieldError(fieldState.error)}
            value={field.value}
            onChange={field.onChange}
            // Rust refuses times before now (appointments::save).
            min={localIsoDate(Date.now())}
          />
        )}
      />
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="appointment-time" className="mb-1">
            {t("appointments.fields.time")}
          </Label>
          <Input
            id="appointment-time"
            type="time"
            dir="ltr"
            className="rtl:text-end"
            aria-invalid={!!errors.scheduledTime}
            aria-describedby={errors.scheduledTime ? "appointment-time-error" : undefined}
            {...register("scheduledTime")}
          />
          {errors.scheduledTime && (
            <p id="appointment-time-error" className="text-xs text-destructive">
              {fieldError(errors.scheduledTime)}
            </p>
          )}
        </div>
        <Controller
          control={control}
          name="doctorId"
          render={({ field, fieldState }) => (
            <SelectField
              id="appointment-doctor"
              label={t("appointments.fields.doctor")}
              placeholder={t("appointments.noDoctor")}
              error={fieldError(fieldState.error)}
              options={doctors}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
      </div>

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel} disabled={isSubmitting}>
          {t("patients.dialog.cancel")}
        </Button>
        <Button type="submit" disabled={isSubmitting}>
          {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
          {isSubmitting ? t("patients.dialog.saving") : t("patients.dialog.save")}
        </Button>
      </DialogFooter>
    </form>
  );
}
