import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { treatmentSchema, type TreatmentValues } from "@/auth/schemas";
import { can, useSession } from "@/auth/store";
import { localIsoDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { saveTreatment, type LocalUser, type Treatment } from "@/lib/patients";
import type { TreatmentFee } from "@/lib/treatment-fees";
import { useTreatmentTypes } from "@/lib/treatment-types";
import { DateField } from "@/components/date-field";
import { FormField } from "@/components/form-field";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { ToothChart } from "@/components/tooth-chart";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";

/**
 * Adds a treatment to a patient, or edits one (`treatment`), with its treating
 * doctor and an optional fee, less an optional discount, that goes into the patient's debts. Saved on this computer first and
 * synced by Rust; the fee never leaves this computer. Opened from the patient page.
 */
export function TreatmentDialog({
  open,
  onOpenChange,
  patientId,
  patientName,
  treatment,
  fee,
  canChangeFee,
  users,
  defaultPerformer,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patientId: string;
  patientName: string;
  treatment?: Treatment;
  /** The fee of `treatment`, if it has one. */
  fee?: TreatmentFee;
  /** Whether the user logged in may change `fee` (`canChangeFinancial`). */
  canChangeFee: boolean;
  /** Everyone known here: one of the doctors among them must be picked as its treating doctor. */
  users: LocalUser[];
  /** Picked for a new treatment: the user logged in if a doctor, otherwise "" (still to be picked). */
  defaultPerformer: string;
  onSaved: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens. */}
        {open && (
          <TreatmentForm
            patientId={patientId}
            patientName={patientName}
            treatment={treatment}
            fee={fee}
            canChangeFee={canChangeFee}
            users={users}
            defaultPerformer={defaultPerformer}
            onSaved={onSaved}
            onCancel={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function TreatmentForm({
  patientId,
  patientName,
  treatment,
  fee,
  canChangeFee,
  users,
  defaultPerformer,
  onSaved,
  onCancel,
}: {
  patientId: string;
  patientName: string;
  treatment?: Treatment;
  fee?: TreatmentFee;
  canChangeFee: boolean;
  users: LocalUser[];
  defaultPerformer: string;
  onSaved: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const session = useSession();
  const types = useTreatmentTypes();
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    register,
    handleSubmit,
    control,
    watch,
    formState: { errors, isSubmitting },
  } = useForm<TreatmentValues>({
    resolver: zodResolver(treatmentSchema),
    defaultValues: {
      performedOn: localIsoDate(treatment?.performedAt ?? Date.now()),
      treatmentTypeId: treatment?.treatmentTypeId ?? "",
      tooth: treatment?.tooth ?? "",
      procedure: treatment?.procedure ?? "",
      notes: treatment?.notes ?? "",
      performedBy: treatment ? (treatment.performedBy ?? "") : defaultPerformer,
      fee: fee?.amount ?? null,
      discount: fee?.discount || null,
    },
  });
  const [typedFee, typedDiscount] = watch(["fee", "discount"]);

  // `values` are already checked and trimmed by the schema.
  async function submit(values: TreatmentValues) {
    setError(null);
    try {
      await saveTreatment(
        {
          patientId,
          performedBy: values.performedBy,
          performedAt: performedAt(values.performedOn!, treatment?.performedAt),
          treatmentTypeId: values.treatmentTypeId,
          tooth: values.tooth,
          procedure: values.procedure,
          notes: values.notes,
        },
        values.fee === null ? null : { amount: values.fee, discount: values.discount ?? 0 },
        treatment?.id,
      );
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  // The doctors, plus whoever the treatment already names (no longer a doctor, or not known here).
  const doctors = users.filter((user) => user.isDoctor);
  const performers = doctors.map((user) => ({ value: user.id, label: user.fullName || user.username }));
  const named = treatment?.performedBy;
  if (named && !doctors.some((user) => user.id === named)) {
    const user = users.find((candidate) => candidate.id === named);
    performers.push({ value: named, label: user ? user.fullName || user.username : t("treatments.performedByUnknown") });
  }

  // The active types, plus the one the treatment already has (no longer active, or not pulled yet).
  const typeOptions = (types ?? []).filter((type) => type.active).map((type) => ({ value: type.id, label: type.name }));
  const kept = treatment?.treatmentTypeId;
  if (kept && !typeOptions.some((option) => option.value === kept)) {
    const type = types?.find((candidate) => candidate.id === kept);
    typeOptions.push({ value: kept, label: type ? t("treatments.typeInactive", { name: type.name }) : t("treatments.typeMissing") });
  }
  const noActiveTypes = types !== null && !types.some((type) => type.active);

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{treatment ? t("treatments.dialog.editTitle") : t("treatments.dialog.addTitle")}</DialogTitle>
        <DialogDescription>{patientName}</DialogDescription>
      </DialogHeader>

      <Controller
        control={control}
        name="performedOn"
        render={({ field, fieldState }) => (
          <DateField
            id="treatment-date"
            label={t("treatments.fields.performedOn")}
            error={fieldError(fieldState.error)}
            value={field.value}
            onChange={field.onChange}
          />
        )}
      />
      <Controller
        control={control}
        name="treatmentTypeId"
        render={({ field, fieldState }) => (
          <SelectField
            id="treatment-type"
            label={t("treatments.fields.type")}
            placeholder={t("treatments.typePlaceholder")}
            error={fieldError(fieldState.error)}
            options={typeOptions}
            value={field.value}
            onValueChange={field.onChange}
            triggerRef={field.ref}
          />
        )}
      />
      {noActiveTypes && <p className="-mt-2 text-xs text-muted-foreground">{t("treatments.hints.noTypes")}</p>}
      <FormField
        id="treatment-procedure"
        label={t("treatments.fields.procedure")}
        hint={t("treatments.hints.procedure")}
        error={fieldError(errors.procedure)}
        maxLength={200}
        {...register("procedure")}
      />
      <Controller
        control={control}
        name="performedBy"
        render={({ field, fieldState }) => (
          <SelectField
            id="treatment-performed-by"
            label={t("treatments.fields.performedBy")}
            placeholder={t("treatments.performedByNone")}
            error={fieldError(fieldState.error)}
            options={performers}
            value={field.value}
            onValueChange={field.onChange}
            triggerRef={field.ref}
          />
        )}
      />
      {doctors.length === 0 && <p className="-mt-2 text-xs text-muted-foreground">{t("treatments.hints.noDoctors")}</p>}
      <Controller
        control={control}
        name="tooth"
        render={({ field }) => (
          <ToothChart
            id="treatment-tooth"
            label={t("treatments.fields.tooth")}
            hint={t("treatments.hints.tooth")}
            value={field.value}
            onChange={field.onChange}
          />
        )}
      />
      {/* Without the permission to record fees, Rust keeps the fee as it is. */}
      {can(session, "finance.record") && (
        <div className="grid gap-4 sm:grid-cols-2">
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="treatment-fee" className="mb-1">
              {t("treatments.fields.fee")}
            </Label>
            <Controller
              control={control}
              name="fee"
              render={({ field, fieldState }) => (
                <MoneyInput
                  id="treatment-fee"
                  ref={field.ref}
                  disabled={!canChangeFee}
                  aria-invalid={!!fieldState.error}
                  aria-describedby="treatment-fee-note"
                  value={field.value}
                  onChange={field.onChange}
                />
              )}
            />
            <p id="treatment-fee-note" className={errors.fee ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
              {errors.fee
                ? fieldError(errors.fee)
                : canChangeFee
                  ? t("treatments.hints.fee")
                  : t("payments.errors.notAllowed")}
            </p>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="treatment-discount" className="mb-1">
              {t("treatments.fields.discount")}
            </Label>
            <Controller
              control={control}
              name="discount"
              render={({ field, fieldState }) => (
                <MoneyInput
                  id="treatment-discount"
                  ref={field.ref}
                  disabled={!canChangeFee}
                  aria-invalid={!!fieldState.error}
                  aria-describedby="treatment-discount-note"
                  value={field.value}
                  onChange={field.onChange}
                />
              )}
            />
            <p id="treatment-discount-note" className={errors.discount ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
              {errors.discount
                ? fieldError(errors.discount)
                : typedFee && typedDiscount && typedDiscount <= typedFee
                  ? t("treatments.hints.payable", { amount: formatMoney(typedFee - typedDiscount) })
                  : t("treatments.hints.discount")}
            </p>
          </div>
        </div>
      )}
      <TextareaField
        id="treatment-notes"
        label={t("treatments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={5000}
        rows={3}
        {...register("notes")}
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

/**
 * When a treatment picked for day `iso` took place: its earlier time if that day
 * did not change, now if it is today, otherwise noon of that day (local time).
 */
function performedAt(iso: string, previous?: number): number {
  if (previous !== undefined && localIsoDate(previous) === iso) return previous;
  if (localIsoDate(Date.now()) === iso) return Date.now();
  const [year, month, day] = iso.split("-").map(Number);
  return new Date(year, month - 1, day, 12).getTime();
}
