import { z } from "zod";
import type { ParseKeys } from "i18next";
import { MIN_PASSWORD_LENGTH, USERNAME_PATTERN } from "./session";
import { IDENTITY_CODE_PATTERN, LICENSE_NUMBER_PATTERN, PHONE_PATTERN, POSTAL_CODE_PATTERN } from "./setup";
import { parseAmount } from "@/i18n/currency";
import { isRecoveryKeyFormat } from "@/lib/backup";
import { CARD_LAST4_PATTERN, MAX_TOP_UP_RIALS, PAYMENT_REFERENCE_PATTERN } from "@/lib/billing";
import { ALERT_CATEGORIES, ALERT_SEVERITIES } from "@/lib/medical-alerts";
import { MAX_EMPLOYMENT_REASON } from "@/lib/employment";
import { ITEM_QUANTITY_MAX, itemTotal } from "@/lib/invoices";
import { MEDICAL_CODE_PATTERN } from "@/lib/members";
import { BLOOD_TYPES } from "@/lib/patients";
import { COLLEAGUE_PAYMENT_KINDS } from "@/lib/colleague-payments";
import { SUPPLIER_KINDS } from "@/lib/suppliers";
import {
  PAYMENT_KINDS,
  PAYMENT_METHODS,
  PATIENT_PAYMENT_REFERENCE_MAX,
  PATIENT_PAYMENT_REFERENCE_PATTERN,
} from "@/lib/payments";

/**
 * Form rules. Error messages are translation keys, translated while rendering
 * (see `fieldError` in src/lib/form.ts) so they follow language changes.
 * The server checks sign-up and setup again. Login only requires both fields, so
 * accounts made under older rules can still log in.
 */
const message = (key: ParseKeys) => key;

const required = z.string().min(1, message("auth.validation.required"));
const requiredText = z.string().trim().min(1, message("auth.validation.required"));
const username = z.string().trim().regex(USERNAME_PATTERN, message("auth.validation.usernameFormat"));
const newPassword = z
  .string()
  // Counted in characters (code points) like the server, not UTF-16 units.
  .refine((v) => [...v].length >= MIN_PASSWORD_LENGTH, message("auth.validation.passwordLength"))
  .regex(/[0-9]/, message("auth.validation.passwordDigit"))
  .regex(/[a-z]/, message("auth.validation.passwordLower"))
  .regex(/[A-Z]/, message("auth.validation.passwordUpper"));
const passwordsMatch = (v: { password: string; confirmPassword: string }) => v.confirmPassword === v.password;
const passwordMismatch = { path: ["confirmPassword"], message: message("auth.validation.passwordMismatch") };

export const loginSchema = z.object({
  username: required,
  password: required,
});
export type LoginValues = z.infer<typeof loginSchema>;

const phone = z.string().trim().regex(PHONE_PATTERN, message("setup.validation.phoneFormat"));
/** Optional: empty, or an email address of at most 254 characters (the server's rule). */
const optionalEmail = (error: ParseKeys) =>
  z
    .string()
    .trim()
    .refine((v) => v === "" || (v.length <= 254 && z.email().safeParse(v).success), error);
const email = optionalEmail(message("setup.validation.emailFormat"));

/** A medical council code: empty, or in the server's format. */
const optionalMedicalCode = z
  .string()
  .trim()
  .refine((v) => v === "" || MEDICAL_CODE_PATTERN.test(v), message("members.medicalCode.errors.format"));
const medicalCodeMissing = { path: ["medicalCode"], message: message("members.medicalCode.errors.required") };

/** A date field's value: "" when empty, null while incomplete or not a real day (src/components/date-field.tsx). */
const optionalDate = z.string().nullable().refine((v) => v !== null, message("patients.errors.invalidBirthDate"));

// Typed in any case, with spaces or dashes; sent the way the server takes it.
const identityCode = z
  .string()
  .transform((v) => v.replace(/[\s-]/g, "").toUpperCase())
  .pipe(z.string().regex(IDENTITY_CODE_PATTERN, message("setup.validation.identityCodeFormat")));

/** Every account has an identity (unique across the system) and a mobile number; an email is optional. */
export const registerSchema = z
  .object({
    fullName: requiredText,
    identityCode,
    phone,
    email,
    username,
    password: newPassword,
    confirmPassword: z.string(),
  })
  .refine(passwordsMatch, passwordMismatch);
export type RegisterValues = z.infer<typeof registerSchema>;

/** A new password in place of a temporary one: the sign-up rules. */
export const changePasswordSchema = z
  .object({
    password: newPassword,
    confirmPassword: z.string(),
  })
  .refine(passwordsMatch, passwordMismatch);
export type ChangePasswordValues = z.infer<typeof changePasswordSchema>;

/**
 * The user's own account: what can be changed (src/components/profile-dialog.tsx).
 * A doctor needs a medical council code: the one on file is shown in the field.
 */
export const profileSchema = z
  .object({
    fullName: requiredText,
    phone,
    email,
    birthDate: optionalDate,
    isDoctor: z.boolean(),
    medicalCode: optionalMedicalCode,
  })
  .refine((v) => !v.isDoctor || v.medicalCode !== "", medicalCodeMissing);
/** As the form holds them (the birth date may be null while being typed). */
export type ProfileFormValues = z.input<typeof profileSchema>;
export type ProfileValues = z.infer<typeof profileSchema>;

/** The user's own password (src/components/profile-dialog.tsx): the current one, then the new one twice. */
export const changeOwnPasswordSchema = z
  .object({
    currentPassword: required,
    password: newPassword,
    confirmPassword: z.string(),
  })
  .refine(passwordsMatch, passwordMismatch)
  .refine((v) => v.password !== v.currentPassword, {
    path: ["password"],
    message: message("auth.errors.passwordUnchanged"),
  });
export type ChangeOwnPasswordValues = z.infer<typeof changeOwnPasswordSchema>;

/** The lock screen: only the password; Rust checks it. */
export const unlockSchema = z.object({
  password: required,
});
export type UnlockValues = z.infer<typeof unlockSchema>;

// --- First start: the clinic this computer joins (src/pages/clinic-setup.tsx) ---

/** A point picked on the map; null until one is picked. */
const location = z
  .object({ latitude: z.number(), longitude: z.number() })
  .nullable()
  // The server takes 0, 0 for "never set".
  .refine((v) => v !== null && (v.latitude !== 0 || v.longitude !== 0), message("setup.validation.locationRequired"));

const clinicFields = {
  name: requiredText,
  licenseNumber: z.string().trim().regex(LICENSE_NUMBER_PATTERN, message("setup.validation.licenseNumberFormat")),
  phone,
  // Picked from the lists (select values are strings); the province only narrows the cities.
  provinceId: z.string().min(1, message("setup.validation.provinceRequired")),
  cityId: z.string().min(1, message("setup.validation.cityRequired")),
  address: requiredText,
  postalCode: z.string().trim().regex(POSTAL_CODE_PATTERN, message("setup.validation.postalCodeFormat")),
  location,
};

/** A new clinic, for an account with an identity on file. */
export const clinicSchema = z.object({ ...clinicFields, identityCode: z.string() });

/** A new clinic, for an old account without an identity on file: it is saved with the clinic. */
export const clinicWithIdentitySchema = z.object({ ...clinicFields, identityCode });

export type ClinicValues = z.infer<typeof clinicWithIdentitySchema>;

// --- Patients (src/components/patient-dialog.tsx, treatment-dialog.tsx) -----

// Rust checks lengths again (src-tauri/src/patients.rs); the inputs' maxLength keeps them in range.

/** Empty, or the same rule as the clinic's phone; typed with spaces or dashes, sent without them. */
const optionalPhone = (error: ParseKeys) =>
  z
    .string()
    .transform((v) => v.replace(/[\s-]/g, ""))
    .pipe(z.string().refine((v) => v === "" || PHONE_PATTERN.test(v), error));

export const patientSchema = z.object({
  identityCode,
  firstName: z.string().trim().min(1, message("patients.errors.nameRequired")),
  lastName: z.string().trim().min(1, message("patients.errors.nameRequired")),
  fatherName: z.string().trim(),
  supplementaryInsurance: z.string().trim(),
  birthDate: optionalDate,
  gender: z.enum(["", "male", "female"]),
  bloodType: z.enum(["", ...BLOOD_TYPES]),
  phone: optionalPhone(message("patients.errors.invalidPhone")),
  landline: optionalPhone(message("patients.errors.invalidLandline")),
  email: optionalEmail(message("patients.errors.invalidEmail")),
  address: z.string().trim(),
  medicalNotes: z.string().trim(),
});
/** As the form holds them (the birth date may be null while being typed). */
export type PatientFormValues = z.input<typeof patientSchema>;
export type PatientValues = z.infer<typeof patientSchema>;

export const treatmentSchema = z
  .object({
    performedOn: z
      .string()
      .nullable()
      .refine((v) => !!v, message("treatments.errors.invalidDate")),
    /** A TreatmentType id. */
    treatmentTypeId: z.string().min(1, message("treatments.errors.typeRequired")),
    tooth: z.string().trim(),
    procedure: z.string().trim(),
    notes: z.string().trim(),
    /** The LocalUser id of the treating doctor. */
    performedBy: z.string().min(1, message("treatments.errors.performerRequired")),
    /** A stored amount from <MoneyInput>; null for no fee. */
    fee: z
      .number()
      .nullable()
      .refine((v) => v === null || v > 0, message("treatments.errors.invalidFee")),
    /** A stored amount from <MoneyInput> taken off the fee; null for none. */
    discount: z.number().nullable(),
  })
  .refine((v) => !v.discount || (v.discount > 0 && v.fee !== null && v.discount <= v.fee), {
    path: ["discount"],
    message: message("treatments.errors.invalidDiscount"),
  });
export type TreatmentValues = z.infer<typeof treatmentSchema>;

// --- Appointments (src/components/appointment-dialog.tsx) -------------------

export const appointmentSchema = z.object({
  scheduledOn: z
    .string()
    .nullable()
    .refine((v) => !!v, message("appointments.errors.invalidTime")),
  scheduledTime: z.string().regex(/^([01]\d|2[0-3]):[0-5]\d$/, message("appointments.errors.invalidTime")),
  /** The LocalUser id of the doctor, or NO_DOCTOR. */
  doctorId: z.string(),
});
export type AppointmentValues = z.infer<typeof appointmentSchema>;

// --- Medical alerts (src/components/medical-alert-dialog.tsx) ---------------

export const medicalAlertSchema = z.object({
  category: z.enum(ALERT_CATEGORIES),
  severity: z.enum(ALERT_SEVERITIES),
  // On one line, as the server wants it.
  title: z
    .string()
    .transform((v) => v.split(/\s+/).filter(Boolean).join(" "))
    .pipe(z.string().min(1, message("patients.alerts.errors.titleRequired"))),
  details: z.string().trim(),
});
export type MedicalAlertFormValues = z.input<typeof medicalAlertSchema>;
export type MedicalAlertValues = z.output<typeof medicalAlertSchema>;

// --- Subscription purchase and top-ups (src/components/transfer-fields.tsx) ---

/** A transfer the owner made, as reported. */
const transferFields = z.object({
  accountId: z.string().min(1, message("billing.validation.accountRequired")),
  method: z.enum(["cardToCard", "bankTransfer"]),
  reference: z.string().trim().regex(PAYMENT_REFERENCE_PATTERN, message("billing.validation.referenceFormat")),
  /** Days before today the money was sent, "0" for today. */
  daysAgo: z.string(),
  payerCardLast4: z.string().trim(),
});
export type TransferValues = z.infer<typeof transferFields>;

const cardLast4Given = (v: TransferValues) => v.method !== "cardToCard" || CARD_LAST4_PATTERN.test(v.payerCardLast4);
const cardLast4Missing = { path: ["payerCardLast4"], message: message("billing.validation.cardLast4Format") };

/** Buying a plan: the amount is the quote's, never typed. */
export const paymentSchema = transferFields
  .extend({ mode: z.enum(["extend", "upgradeNow"]) })
  .refine(cardLast4Given, cardLast4Missing);
export type PaymentValues = z.infer<typeof paymentSchema>;

/** Topping up the assistant's balance. */
export const aiTopUpSchema = transferFields
  .extend({
    /** A clinic's id, or `ALL_CLINICS`. */
    scope: z.string(),
    /** A stored amount from <MoneyInput>; null while empty. */
    amountRials: z
      .number()
      .nullable()
      .refine((v) => v !== null && v > 0 && v <= MAX_TOP_UP_RIALS, message("billing.validation.topUpAmount")),
  })
  .refine(cardLast4Given, cardLast4Missing);
export type AiTopUpValues = z.infer<typeof aiTopUpSchema>;
/** The shared balance; a list cannot hold an empty value. */
export const ALL_CLINICS = "all";

// --- Database page (src/components/*-database-dialog.tsx) ------------------

// Every database action also asks for the user's own account password ("is it
// really you?"); Rust checks it.

/** The backup password follows the same rules as an account password. */
export const exportDatabaseSchema = z
  .object({
    password: newPassword,
    confirmPassword: z.string(),
    accountPassword: required,
  })
  .refine(passwordsMatch, passwordMismatch);
export type ExportDatabaseValues = z.infer<typeof exportDatabaseSchema>;

export const restoreDatabaseSchema = z.object({
  mode: z.enum(["replace", "merge"]),
  path: z.string().min(1, message("backup.validation.fileRequired")),
  recoveryKey: z.string().trim().refine(isRecoveryKeyFormat, message("backup.validation.recoveryKeyFormat")),
  password: required,
  accountPassword: required,
});
export type RestoreDatabaseValues = z.infer<typeof restoreDatabaseSchema>;

/** Clearing is also confirmed by typing one's own username, exactly as shown. */
export function clearDatabaseSchema(username: string) {
  return z.object({
    confirmation: z.string().trim().refine((v) => v === username, message("database.validation.confirmationMismatch")),
    accountPassword: required,
  });
}
export type ClearDatabaseValues = z.infer<ReturnType<typeof clearDatabaseSchema>>;

// --- Working hours (src/components/work-hours-dialog.tsx, member-dialog.tsx) ---

/** "HH:MM" from a time input (24 hours). */
const TIME_PATTERN = /^([01][0-9]|2[0-3]):[0-5][0-9]$/;

/** One entry and its exit on the form's day. */
const workHoursRow = z.object({
  start: z.string().regex(TIME_PATTERN, message("workHours.validation.timeFormat")),
  /** "" while still at work. */
  end: z.string().refine((v) => v === "" || TIME_PATTERN.test(v), message("workHours.validation.timeFormat")),
});

/** Minutes since midnight of "HH:MM". */
const minutesOf = (time: string) => Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5));

/**
 * A day and all its entry/exit rows (none empties the day). An exit of "00:00" is
 * midnight at the day's end, an empty one means still at work. Rows may not overlap,
 * and an open row must be the last. Rust checks the times again (no future, no
 * overlap with other days: src-tauri/src/work_hours.rs).
 */
export const workHoursSchema = z.object({
  day: z
    .string()
    .nullable()
    .refine((v) => !!v, message("workHours.validation.dayRequired")),
  rows: z.array(workHoursRow).superRefine((rows, ctx) => {
    const spans: { index: number; start: number; end: number }[] = [];
    rows.forEach((row, index) => {
      if (!TIME_PATTERN.test(row.start) || (row.end !== "" && !TIME_PATTERN.test(row.end))) return;
      const start = minutesOf(row.start);
      const end = row.end === "" ? Infinity : row.end === "00:00" ? 24 * 60 : minutesOf(row.end);
      if (end <= start) {
        ctx.addIssue({ code: "custom", path: [index, "end"], message: message("workHours.validation.endBeforeStart") });
      } else {
        spans.push({ index, start, end });
      }
    });
    spans.sort((a, b) => a.start - b.start);
    for (let i = 1; i < spans.length; i++) {
      if (spans[i].start < spans[i - 1].end) {
        ctx.addIssue({ code: "custom", path: [spans[i].index, "start"], message: message("workHours.validation.overlap") });
      }
    }
  }),
});
export type WorkHoursFormValues = z.input<typeof workHoursSchema>;
export type WorkHoursValues = z.infer<typeof workHoursSchema>;

/** A day's notes; empty removes them. */
export const dayNoteSchema = z.object({
  notes: z.string().trim(),
});
export type DayNoteValues = z.infer<typeof dayNoteSchema>;

/** A new reminder on a day of the home calendar. */
export const reminderSchema = z.object({
  text: requiredText,
  private: z.boolean(),
});
export type ReminderValues = z.infer<typeof reminderSchema>;

/**
 * A user of the clinic, new or not registered yet: who they are, not an account.
 * They sign up with the same identification code to log in. Phone and birth date
 * are optional; the medical council code is required for a doctor.
 */
export const memberSchema = z
  .object({
    fullName: requiredText,
    identityCode,
    phone: z.string().trim().refine((v) => v === "" || PHONE_PATTERN.test(v), message("setup.validation.phoneFormat")),
    email,
    birthDate: optionalDate,
    isDoctor: z.boolean(),
    medicalCode: optionalMedicalCode,
  })
  .refine((v) => !v.isDoctor || v.medicalCode !== "", medicalCodeMissing);
/** As the form holds them (the birth date may be null while being typed). */
export type MemberFormValues = z.input<typeof memberSchema>;
export type MemberValues = z.infer<typeof memberSchema>;

/** The medical council code asked for when marking a registered colleague as a doctor. */
export const doctorMedicalCodeSchema = z
  .object({ medicalCode: optionalMedicalCode })
  .refine((v) => v.medicalCode !== "", medicalCodeMissing);
export type DoctorMedicalCodeValues = z.infer<typeof doctorMedicalCodeSchema>;

// --- Payments (src/components/payment-dialog.tsx, payment-fields.tsx) ------

/**
 * When, how much and how money moved: patient payments, expenses and invoice
 * payments alike. Rust checks everything again (src-tauri/src/payments.rs).
 */
const moneyMovementFields = {
  paidOn: z
    .string()
    .nullable()
    .refine((v) => !!v, message("payments.errors.invalidDate")),
  /** "HH:MM", 24 hours. */
  paidTime: z.string().regex(TIME_PATTERN, message("payments.errors.invalidTime")),
  /** A stored amount from <MoneyInput>; null while empty. */
  amount: z
    .number()
    .nullable()
    .refine((v) => v !== null && v > 0, message("payments.errors.invalidAmount")),
  method: z.enum(PAYMENT_METHODS, message("payments.errors.invalidMethod")),
  // Spaces are dropped, as Rust does.
  reference: z
    .string()
    .transform((v) => v.replace(/\s/g, ""))
    .pipe(
      z
        .string()
        .max(PATIENT_PAYMENT_REFERENCE_MAX, message("payments.errors.invalidReference"))
        .regex(PATIENT_PAYMENT_REFERENCE_PATTERN, message("payments.errors.invalidReference")),
    ),
  notes: z.string().trim(),
};

export const moneyMovementSchema = z.object(moneyMovementFields);
/** As the form holds them (the date may be null while being typed). */
export type MoneyMovementFormValues = z.input<typeof moneyMovementSchema>;
export type MoneyMovementValues = z.infer<typeof moneyMovementSchema>;

/** `owed`: what the patient owes before this payment; Infinity until it is known (Rust checks it anyway). */
export const patientPaymentSchema = (owed: number) =>
  moneyMovementSchema
    .extend({
      kind: z.enum(PAYMENT_KINDS),
      /** A stored amount from <MoneyInput>; null while empty. Unused for a refund. */
      discount: z.number().nullable(),
    })
    .refine((v) => v.kind === "refund" || !v.discount || (v.discount > 0 && (v.amount ?? 0) + v.discount <= owed), {
      path: ["discount"],
      message: message("payments.errors.invalidDiscount"),
    });
type PatientPaymentSchema = ReturnType<typeof patientPaymentSchema>;
/** As the form holds them (the date may be null while being typed). */
export type PatientPaymentFormValues = z.input<PatientPaymentSchema>;
export type PatientPaymentValues = z.infer<PatientPaymentSchema>;

/** A role's name and description; its permissions are picked beside the form (src/components/role-editor-dialog.tsx). */
export const roleSchema = z.object({
  name: requiredText,
  description: z.string().trim(),
});
export type RoleValues = z.infer<typeof roleSchema>;

// --- Employment (src/components/end-employment-dialog.tsx, end-my-employment-dialog.tsx) ---

const employmentReason = z.string().trim().max(MAX_EMPLOYMENT_REASON, message("employees.validation.reasonTooLong"));

export const endEmploymentSchema = z.object({ reason: employmentReason });
export type EndEmploymentValues = z.infer<typeof endEmploymentSchema>;

export const endMyEmploymentSchema = z.object({ reason: employmentReason, accountPassword: required });
export type EndMyEmploymentValues = z.infer<typeof endMyEmploymentSchema>;

// --- Expenses (src/components/expense-dialog.tsx, expense-categories-dialog.tsx) ---

// Rust checks everything again (src-tauri/src/expenses.rs); the inputs' maxLength keeps lengths in range.

/** A number typed with the language's digits and separators (see parseAmount); NaN when it is not one. */
const typedNumber = (languageCode: string, error: ParseKeys, valid: (value: number) => boolean) =>
  z
    .string()
    .transform((v) => parseAmount(v, languageCode) ?? NaN)
    .refine(valid, error);

const expenseName = z.string().trim().min(1, message("expenses.errors.nameRequired"));

export const expenseSchema = z.object({
  ...moneyMovementFields,
  /** An id, or NO_CHOICE (src/components/expense-parts.tsx). */
  categoryId: z.string(),
  title: expenseName,
  payee: z.string().trim(),
});
export type ExpenseFormValues = z.input<typeof expenseSchema>;
export type ExpenseValues = z.infer<typeof expenseSchema>;

export const expenseCategorySchema = z.object({ name: expenseName });
export type ExpenseCategoryValues = z.infer<typeof expenseCategorySchema>;

// --- Payments to colleagues (src/components/colleague-payment-dialog.tsx) ----

export const colleaguePaymentSchema = z.object({
  ...moneyMovementFields,
  userId: z.string().min(1, message("colleaguePayments.errors.colleagueRequired")),
  kind: z.enum(COLLEAGUE_PAYMENT_KINDS),
});
export type ColleaguePaymentFormValues = z.input<typeof colleaguePaymentSchema>;
export type ColleaguePaymentValues = z.infer<typeof colleaguePaymentSchema>;

// --- Suppliers (src/components/supplier-dialog.tsx) -------------------------

/** Rust reads the phone numbers in any common form and checks them (src-tauri/src/suppliers.rs). */
export const supplierSchema = z.object({
  kind: z.enum(SUPPLIER_KINDS),
  // On one line, as the server wants it.
  name: z
    .string()
    .transform((v) => v.split(/\s+/).filter(Boolean).join(" "))
    .pipe(z.string().min(1, message("suppliers.errors.invalidName"))),
  mobile: z.string().trim(),
  landline: z.string().trim(),
  /** Only narrows the cities; an id or NO_CHOICE (src/components/expense-parts.tsx). */
  provinceId: z.string(),
  /** An id, or NO_CHOICE. */
  cityId: z.string(),
  address: z.string().trim(),
  notes: z.string().trim(),
});
export type SupplierFormValues = z.input<typeof supplierSchema>;
export type SupplierValues = z.infer<typeof supplierSchema>;

// --- Invoices (src/components/invoice-dialog.tsx, invoice-payment-dialog.tsx) ---

// Rust checks everything again and computes every total (src-tauri/src/invoices.rs).

export function invoiceSchema(languageCode: string) {
  const item = z.object({
    name: z.string().trim().min(1, message("invoices.errors.itemNameRequired")),
    unit: z.string().trim(),
    quantity: typedNumber(
      languageCode,
      message("invoices.errors.invalidQuantity"),
      (v) => v > 0 && v <= ITEM_QUANTITY_MAX,
    ),
    /** A stored amount from <MoneyInput>; 0 for something free. */
    unitPrice: z
      .number()
      .nullable()
      .refine((v) => v !== null && v >= 0, message("invoices.errors.invalidUnitPrice")),
  });
  return z
    .object({
      supplierId: z.string().min(1, message("invoices.errors.supplierRequired")),
      issuedOn: z
        .string()
        .nullable()
        .refine((v) => !!v, message("invoices.errors.invalidDate")),
      notes: z.string().trim(),
      items: z.array(item).min(1, message("invoices.errors.noItems")),
      /** A stored amount from <MoneyInput> taken off the items' total; null for none. */
      discount: z.number().nullable(),
    })
    .refine(
      (v) =>
        !v.discount ||
        (v.discount > 0 && v.discount <= v.items.reduce((sum, item) => sum + itemTotal(item.quantity, item.unitPrice ?? 0), 0)),
      { path: ["discount"], message: message("invoices.errors.invalidDiscount") },
    );
}
export type InvoiceFormValues = z.input<ReturnType<typeof invoiceSchema>>;
export type InvoiceValues = z.infer<ReturnType<typeof invoiceSchema>>;

