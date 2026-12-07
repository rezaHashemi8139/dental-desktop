import { useState } from "react";
import { Controller, useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, PencilIcon, SearchIcon } from "lucide-react";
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
  birthDate: "",
  gender: "",
  bloodType: "",
  phone: "",
  landline: "",
  email: "",
  address: "",
  medicalNotes: "",
};

/** The server has no patient with the code: a new patient. */
const NOT_FOUND_ERROR = "patients.errors.historyNotFound";
/** Rust refused the code itself: shown under the code field. */
const INVALID_CODE_ERROR = "person.errors.invalidIdentityCode";
/** The server could not be asked: the patient is entered by hand and synced later. */
const OFFLINE_ERRORS = new Set(["patients.errors.historyNeedsServer", "errors.network"]);

/**
 * What looking up a new patient's code found: "local" on this computer, "server"
 * on the server, "notFound" nowhere, "offline" the server could not be asked.
 */
type LookupResult = "local" | "server" | "notFound" | "offline";

/**
 * Adds a patient, or edits one (`patient`). Saved on this computer first and
 * synced by Rust (src/lib/patients.ts). A new patient's code is entered first and
 * looked up among this computer's patients, then on the server; the other fields
 * follow, filled in with what this or another clinic already recorded.
 */
export function PatientDialog({
  open,
  onOpenChange,
  patient,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  patient?: Patient;
  onSaved: (patient: Patient) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form each time the dialog opens. */}
        {open && <PatientForm patient={patient} onSaved={onSaved} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function PatientForm({
  patient,
  onSaved,
  onCancel,
}: {
  patient?: Patient;
  onSaved: (patient: Patient) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [searching, setSearching] = useState(false);
  // Null until a new patient's code has been looked up: only the code is shown until then.
  const [lookup, setLookup] = useState<LookupResult | null>(null);
  const enteringCode = !patient && lookup === null;
  // The server has this patient: their code is fixed (patients::save_patient).
  const identityLocked = !!patient && (patient.syncState === "synced" || patient.syncState === "changed");
  const {
    register,
    handleSubmit,
    control,
    getValues,
    setValue,
    setFocus,
    trigger,
    setError: setFieldError,
    formState: { errors, isSubmitting },
  } = useForm<PatientFormValues, unknown, PatientValues>({
    resolver: zodResolver(patientSchema),
    defaultValues: {
      identityCode: patient?.identity ?? "",
      firstName: patient?.firstName ?? "",
      lastName: patient?.lastName ?? "",
      fatherName: patient?.fatherName ?? "",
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
    setValue("birthDate", found.birthDate, options);
    setValue("gender", found.gender, options);
    setValue("bloodType", found.bloodType, options);
    setValue("phone", found.phone, options);
    setValue("landline", found.landline, options);
    setValue("email", found.email, options);
    setValue("address", found.address, options);
    setValue("medicalNotes", found.medicalNotes, options);
  }

  // A patient already on this computer is filled in from here (saving then updates
  // them, see savePatient); otherwise the server is asked, which logs the lookup.
  async function findPatient(): Promise<LookupResult> {
    const identity = getValues("identityCode");
    const key = patientSchema.shape.identityCode.parse(identity);
    const local = (await listPatients(key)).patients.find((p) => p.identity === key);
    if (local) {
      fillForm(local);
      return "local";
    }
    try {
      fillForm(await patientHistory({ identity }));
      return "server";
    } catch (e) {
      const message = toRustMessage(e);
      if (message.key === NOT_FOUND_ERROR) return "notFound";
      if (OFFLINE_ERRORS.has(message.key)) return "offline";
      throw e;
    }
  }

  async function search() {
    if (!(await trigger("identityCode"))) return;
    setError(null);
    setSearching(true);
    try {
      setLookup(await findPatient());
    } catch (e) {
      const message = toRustMessage(e);
      if (message.key === INVALID_CODE_ERROR) setFieldError("identityCode", { message: message.key });
      else setError(message);
    } finally {
      setSearching(false);
    }
  }

  function changeCode() {
    fillForm(EMPTY_FIELDS);
    setLookup(null);
    setError(null);
    setFocus("identityCode");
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

  const lookupNotices: Record<LookupResult, string> = {
    local: t("patients.lookup.foundLocal"),
    server: t("patients.lookup.found"),
    notFound: t("patients.lookup.notFound"),
    offline: t("patients.lookup.offline"),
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
    <form
      className="flex flex-col gap-4"
      onSubmit={
        enteringCode
          ? (e) => {
              e.preventDefault();
              void search();
            }
          : handleSubmit(submit)
      }
      noValidate
    >
      <DialogHeader>
        <DialogTitle>{patient ? t("patients.dialog.editTitle") : t("patients.dialog.addTitle")}</DialogTitle>
        <DialogDescription>
          {patient ? t("patients.dialog.editDescription") : t("patients.dialog.addDescription")}
        </DialogDescription>
      </DialogHeader>

      <FormField
        id="patient-identity-code"
        label={t("patients.fields.identityCode")}
        hint={identityLocked ? t("patients.errors.identityLocked") : t("patients.hints.identityCode")}
        error={fieldError(errors.identityCode)}
        maxLength={24}
        readOnly={identityLocked || (!patient && !enteringCode) || searching}
        autoFocus={!patient}
        latin
        {...register("identityCode")}
      />
      {lookup && (
        <Alert>
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            {lookupNotices[lookup]}
            <Button type="button" variant="outline" size="sm" onClick={changeCode} disabled={isSubmitting}>
              <PencilIcon data-icon="inline-start" />
              {t("patients.lookup.changeCode")}
            </Button>
          </AlertDescription>
        </Alert>
      )}

      {!enteringCode && (
        <>
          <div className="grid gap-4 sm:grid-cols-2">
            <FormField
              id="patient-first-name"
              label={t("patients.fields.firstName")}
              error={fieldError(errors.firstName)}
              maxLength={100}
              // Mounted once the code has been looked up, or right away when editing.
              autoFocus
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
        </>
      )}

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel} disabled={isSubmitting || searching}>
          {t("patients.dialog.cancel")}
        </Button>
        {enteringCode ? (
          <Button type="submit" disabled={searching}>
            {searching ? <LoaderCircleIcon className="animate-spin" /> : <SearchIcon data-icon="inline-start" />}
            {searching ? t("patients.lookup.working") : t("patients.lookup.search")}
          </Button>
        ) : (
          <Button type="submit" disabled={isSubmitting}>
            {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
            {isSubmitting ? t("patients.dialog.saving") : t("patients.dialog.save")}
          </Button>
        )}
      </DialogFooter>
    </form>
  );
}
