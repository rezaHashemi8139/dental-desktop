import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { medicalAlertSchema, type MedicalAlertFormValues, type MedicalAlertValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import {
  ALERT_CATEGORIES,
  ALERT_SEVERITIES,
  MAX_ALERT_DETAILS,
  MAX_ALERT_TITLE,
  saveMedicalAlert,
  type MedicalAlert,
} from "@/lib/medical-alerts";
import { FormField } from "@/components/form-field";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * Adds a medical alert to a patient, or edits one (`alert`): an edit is a new
 * version, the earlier one stays on the server. Saved on this computer first and
 * synced by Rust. Opened from the patient page.
 */
export function MedicalAlertDialog({
  open,
  onOpenChange,
  patientId,
  patientName,
  alert,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patientId: string;
  patientName: string;
  alert?: MedicalAlert;
  onSaved: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens. */}
        {open && (
          <MedicalAlertForm
            patientId={patientId}
            patientName={patientName}
            alert={alert}
            onSaved={onSaved}
            onCancel={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function MedicalAlertForm({
  patientId,
  patientName,
  alert,
  onSaved,
  onCancel,
}: {
  patientId: string;
  patientName: string;
  alert?: MedicalAlert;
  onSaved: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    register,
    handleSubmit,
    control,
    formState: { errors, isSubmitting },
  } = useForm<MedicalAlertFormValues, unknown, MedicalAlertValues>({
    resolver: zodResolver(medicalAlertSchema),
    defaultValues: {
      category: alert?.category ?? "allergy",
      severity: alert?.severity ?? "warning",
      title: alert?.title ?? "",
      details: alert?.details ?? "",
    },
  });

  // `values` are already checked and trimmed by the schema.
  async function submit(values: MedicalAlertValues) {
    setError(null);
    try {
      await saveMedicalAlert({ patientId, ...values }, alert?.entryId);
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{alert ? t("patients.alerts.dialog.editTitle") : t("patients.alerts.dialog.addTitle")}</DialogTitle>
        <DialogDescription>{patientName}</DialogDescription>
      </DialogHeader>

      <div className="grid gap-4 sm:grid-cols-2">
        <Controller
          control={control}
          name="category"
          render={({ field }) => (
            <SelectField
              id="alert-category"
              label={t("patients.alerts.fields.category")}
              placeholder={t("patients.alerts.fields.category")}
              error={null}
              options={ALERT_CATEGORIES.map((value) => ({ value, label: t(`patients.alerts.categories.${value}`) }))}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
        <Controller
          control={control}
          name="severity"
          render={({ field }) => (
            <SelectField
              id="alert-severity"
              label={t("patients.alerts.fields.severity")}
              placeholder={t("patients.alerts.fields.severity")}
              error={null}
              options={ALERT_SEVERITIES.map((value) => ({ value, label: t(`patients.alerts.severities.${value}`) }))}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
      </div>
      <FormField
        id="alert-title"
        label={t("patients.alerts.fields.title")}
        error={fieldError(errors.title)}
        maxLength={MAX_ALERT_TITLE}
        autoFocus
        {...register("title")}
      />
      <TextareaField
        id="alert-details"
        label={t("patients.alerts.fields.details")}
        error={fieldError(errors.details)}
        maxLength={MAX_ALERT_DETAILS}
        rows={3}
        {...register("details")}
      />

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
