import { useEffect, useState } from "react";
import { Controller, useForm, useWatch } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { patientSchema, type PatientFormValues, type PatientValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import {
  BLOOD_TYPE_SYMBOLS,
  BLOOD_TYPES,
  listPatients,
  patientHistory,
  savePatient,
  type BloodType,
  type Gender,
  type Patient,
} from "@/lib/patients";
import { DateField } from "@/components/date-field";
import { FormField } from "@/components/form-field";
import { SelectField, type SelectFieldProps } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** Select items cannot have an empty value: this one stands for "not given". */
const NOT_GIVEN = "unspecified";

/** The fields a lookup fills in. */
type LookedUpFields = Pick<
  Patient,
  | "firstName"
  | "lastName"
  | "fatherName"
  | "supplementaryInsurance"
  | "birthDate"
  | "gender"
  | "bloodType"
  | "phone"
  | "landline"
  | "email"
  | "address"
  | "medicalNotes"
>;

const EMPTY_FIELDS: LookedUpFields = {
  firstName: "",
  lastName: "",
  fatherName: "",
  supplementaryInsurance: "",
  birthDate: "",
  gender: "",
  bloodType: "",
  phone: "",
  landline: "",
  email: "",
  address: "",
  medicalNotes: "",
};

/** How long a new patient's code must stay unchanged before it is looked up. */
const LOOKUP_DELAY_MS = 600;

/** Where a new patient's code was found: on this computer or on the server. */
type LookupSource = "local" | "server";

/**
 * A patient already on this computer is found here (saving then updates them, see
 * savePatient); otherwise the server is asked, which logs the lookup.
 */
async function findPatient(identity: string): Promise<{ source: LookupSource; fields: LookedUpFields }> {
  const local = (await listPatients(identity)).patients.find((p) => p.identity === identity);
  if (local) return { source: "local", fields: local };
  return { source: "server", fields: await patientHistory({ identity }) };
}

/**
 * Adds a patient, or edits one (`patient`). Saved on this computer first and
 * synced by Rust (src/lib/patients.ts). A new patient's code is looked up shortly
 * after it is typed: when this or another clinic already recorded the patient,
 * the other fields are filled in; otherwise nothing changes.
 */
export function PatientDialog({
  open,
  onOpenChange,
  patient,
  initialName,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patient?: Patient;
  /** For a new patient: names to start with (the assistant's not-found card, FR-30). */
  initialName?: { firstName: string; lastName: string };
  onSaved: (patient: Patient) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens. */}
        {open && (
          <PatientForm patient={patient} initialName={initialName} onSaved={onSaved} onCancel={() => onOpenChange(false)} />
        )}
      </DialogContent>
    </Dialog>
  );
}

function PatientForm({
  patient,
  initialName,
  onSaved,
  onCancel,
}: {
  patient?: Patient;
  initialName?: { firstName: string; lastName: string };
  onSaved: (patient: Patient) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [searching, setSearching] = useState(false);
  // Where the form's details came from, until the code is changed again.
  const [lookup, setLookup] = useState<LookupSource | null>(null);
  // The server has this patient: their code is fixed (patients::save_patient).
  const identityLocked = !!patient && (patient.syncState === "synced" || patient.syncState === "changed");
  const {
    register,
    handleSubmit,
    control,
    setValue,
    formState: { errors, isSubmitting },
  } = useForm<PatientFormValues, unknown, PatientValues>({
    resolver: zodResolver(patientSchema),
    defaultValues: {
      identityCode: patient?.identity ?? "",
      firstName: patient?.firstName ?? initialName?.firstName ?? "",
      lastName: patient?.lastName ?? initialName?.lastName ?? "",
      fatherName: patient?.fatherName ?? "",
      supplementaryInsurance: patient?.supplementaryInsurance ?? "",
      birthDate: patient?.birthDate ?? "",
      gender: patient?.gender ?? "",
      bloodType: patient?.bloodType ?? "",
      phone: patient?.phone ?? "",
      landline: patient?.landline ?? "",
      email: patient?.email ?? "",
      address: patient?.address ?? "",
      medicalNotes: patient?.medicalNotes ?? "",
    },
  });

  function fillForm(found: LookedUpFields) {
    const options = { shouldDirty: true } as const;
    setValue("firstName", found.firstName, options);
    setValue("lastName", found.lastName, options);
    setValue("fatherName", found.fatherName, options);
    setValue("supplementaryInsurance", found.supplementaryInsurance, options);
    setValue("birthDate", found.birthDate, options);
    setValue("gender", found.gender, options);
    setValue("bloodType", found.bloodType, options);
    setValue("phone", found.phone, options);
    setValue("landline", found.landline, options);
    setValue("email", found.email, options);
    setValue("address", found.address, options);
    setValue("medicalNotes", found.medicalNotes, options);
  }

  const identityCode = useWatch({ control, name: "identityCode" });
  // A failed lookup (not found, offline, refused) leaves the form as it is.
  useEffect(() => {
    if (patient) return;
    const parsed = patientSchema.shape.identityCode.safeParse(identityCode);
    if (!parsed.success) return;
    let current = true;
    const timer = setTimeout(async () => {
      setSearching(true);
      const found = await findPatient(parsed.data).catch(() => null);
      if (!current) return;
      setSearching(false);
      if (!found) return;
      fillForm(found.fields);
      setLookup(found.source);
    }, LOOKUP_DELAY_MS);
    return () => {
      current = false;
      clearTimeout(timer);
      setSearching(false);
    };
  }, [identityCode, patient]);

  // Details found for the previous code do not belong to the new one.
  function forgetLookup() {
    if (!lookup) return;
    fillForm(EMPTY_FIELDS);
    setLookup(null);
  }

  // `values` are already checked and trimmed by the schema.
  async function submit(values: PatientValues) {
    setError(null);
    try {
      const saved = await savePatient(
        {
          identity: values.identityCode,
          firstName: values.firstName,
          lastName: values.lastName,
          fatherName: values.fatherName,
          supplementaryInsurance: values.supplementaryInsurance,
          birthDate: values.birthDate,
          gender: values.gender,
          bloodType: values.bloodType,
          phone: values.phone,
          landline: values.landline,
          email: values.email,
          address: values.address,
          medicalNotes: values.medicalNotes,
        },
        patient?.id,
      );
      onSaved(saved);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  const lookupNotices: Record<LookupSource, string> = {
    local: t("patients.lookup.foundLocal"),
    server: t("patients.lookup.found"),
  };
  const genders: { value: string; label: string }[] = [
    { value: NOT_GIVEN, label: t("patients.gender.unspecified") },
    { value: "male", label: t("patients.gender.male") },
    { value: "female", label: t("patients.gender.female") },
  ];
  const bloodTypes: SelectFieldProps["options"] = [
    { value: NOT_GIVEN, label: "—" },
    // Symbols such as "A+" keep their order in right-to-left text.
    ...BLOOD_TYPES.map((value) => ({ value, label: <bdi dir="ltr">{BLOOD_TYPE_SYMBOLS[value]}</bdi> })),
  ];

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{patient ? t("patients.dialog.editTitle") : t("patients.dialog.addTitle")}</DialogTitle>
        <DialogDescription>
          {patient ? t("patients.dialog.editDescription") : t("patients.dialog.addDescription")}
        </DialogDescription>
      </DialogHeader>

      <FormField
        id="patient-identity-code"
        label={t("patients.fields.identityCode")}
        hint={
          identityLocked
            ? t("patients.errors.identityLocked")
            : searching
              ? t("patients.lookup.working")
              : t("patients.hints.identityCode")
        }
        error={fieldError(errors.identityCode)}
        maxLength={24}
        readOnly={identityLocked}
        autoFocus={!patient}
        latin
        {...register("identityCode", { onChange: forgetLookup })}
      />
      {lookup && (
        <Alert>
          <AlertDescription>{lookupNotices[lookup]}</AlertDescription>
        </Alert>
      )}

      <div className="grid gap-4 sm:grid-cols-2">
        <FormField
          id="patient-first-name"
          label={t("patients.fields.firstName")}
          error={fieldError(errors.firstName)}
          maxLength={100}
          autoFocus={!!patient}
          {...register("firstName")}
        />
        <FormField
          id="patient-last-name"
          label={t("patients.fields.lastName")}
          error={fieldError(errors.lastName)}
          maxLength={100}
          {...register("lastName")}
        />
        <FormField
          id="patient-father-name"
          label={t("patients.fields.fatherName")}
          error={fieldError(errors.fatherName)}
          maxLength={100}
          {...register("fatherName")}
        />
        <Controller
          control={control}
          name="gender"
          render={({ field }) => (
            <SelectField
              id="patient-gender"
              label={t("patients.fields.gender")}
              placeholder={t("patients.gender.unspecified")}
              error={null}
              options={genders}
              value={field.value || NOT_GIVEN}
              onValueChange={(value) => field.onChange((value === NOT_GIVEN ? "" : value) as Gender)}
              triggerRef={field.ref}
            />
          )}
        />
        <FormField
          id="patient-phone"
          type="tel"
          label={t("patients.fields.phone")}
          error={fieldError(errors.phone)}
          maxLength={16}
          latin
          {...register("phone")}
        />
        <FormField
          id="patient-landline"
          type="tel"
          label={t("patients.fields.landline")}
          error={fieldError(errors.landline)}
          maxLength={16}
          latin
          {...register("landline")}
        />
      </div>
      <FormField
        id="patient-email"
        type="email"
        label={t("patients.fields.email")}
        error={fieldError(errors.email)}
        autoComplete="off"
        maxLength={254}
        latin
        {...register("email")}
      />
      <Controller
        control={control}
        name="birthDate"
        render={({ field, fieldState }) => (
          <DateField
            id="patient-birth-date"
            label={t("patients.fields.birthDate")}
            error={fieldError(fieldState.error)}
            value={field.value}
            onChange={field.onChange}
            clearable
          />
        )}
      />
      <Controller
        control={control}
        name="bloodType"
        render={({ field }) => (
          <SelectField
            id="patient-blood-type"
            label={t("patients.fields.bloodType")}
            placeholder="—"
            error={null}
            options={bloodTypes}
            value={field.value || NOT_GIVEN}
            onValueChange={(value) => field.onChange((value === NOT_GIVEN ? "" : value) as BloodType)}
            triggerRef={field.ref}
          />
        )}
      />
      <FormField
        id="patient-supplementary-insurance"
        label={t("patients.fields.supplementaryInsurance")}
        error={fieldError(errors.supplementaryInsurance)}
        maxLength={100}
        {...register("supplementaryInsurance")}
      />
      <TextareaField
        id="patient-address"
        label={t("patients.fields.address")}
        error={fieldError(errors.address)}
        maxLength={500}
        rows={2}
        {...register("address")}
      />
      <TextareaField
        id="patient-medical-notes"
        label={t("patients.fields.medicalNotes")}
        hint={t("patients.hints.medicalNotes")}
        error={fieldError(errors.medicalNotes)}
        maxLength={5000}
        rows={3}
        {...register("medicalNotes")}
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
