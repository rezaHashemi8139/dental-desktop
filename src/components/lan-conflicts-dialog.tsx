import { useState } from "react";
import type { ParseKeys } from "i18next";
import { useTranslation } from "react-i18next";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { chooseConflict, useConflicts, type Conflict, type ConflictValue } from "@/lib/lan-share";
import { BLOOD_TYPE_SYMBOLS } from "@/lib/patients";
import { MANAGER_ROLE, STAFF_ROLE } from "@/lib/roles";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

const TABLES: Record<string, ParseKeys> = {
  users: "lanShare.records.colleague",
  roles: "lanShare.records.role",
  patients: "lanShare.records.patient",
  suppliers: "lanShare.records.supplier",
  treatments: "lanShare.records.treatment",
  treatment_fees: "lanShare.records.treatmentFee",
  medical_alerts: "lanShare.records.medicalAlert",
  patient_teeth: "lanShare.records.tooth",
  appointments: "lanShare.records.appointment",
  patient_payments: "lanShare.records.patientPayment",
  expense_categories: "lanShare.records.expenseCategory",
  expenses: "lanShare.records.expense",
  invoices: "lanShare.records.invoice",
  invoice_payments: "lanShare.records.invoicePayment",
  colleague_payments: "lanShare.records.colleaguePayment",
  work_hours: "lanShare.records.workHours",
  work_day_notes: "lanShare.records.workHours",
  reminders: "lanShare.records.reminder",
};

/** By column, or by "table.column" where the same column means something else. */
const FIELDS: Record<string, ParseKeys> = {
  "": "lanShare.fields.wholeRecord",
  identity: "patients.fields.identityCode",
  first_name: "patients.fields.firstName",
  last_name: "patients.fields.lastName",
  father_name: "patients.fields.fatherName",
  supplementary_insurance: "patients.fields.supplementaryInsurance",
  birth_date: "patients.fields.birthDate",
  gender: "patients.fields.gender",
  blood_type: "patients.fields.bloodType",
  phone: "patients.fields.phone",
  landline: "patients.fields.landline",
  email: "patients.fields.email",
  address: "patients.fields.address",
  medical_notes: "patients.fields.medicalNotes",
  patient_id: "lanShare.records.patient",
  performed_by: "treatments.fields.performedBy",
  performed_at: "treatments.fields.performedOn",
  treatment_type_id: "treatments.fields.type",
  procedure: "treatments.fields.procedure",
  tooth: "treatments.fields.tooth",
  doctor_id: "appointments.fields.doctor",
  scheduled_at: "appointments.fields.date",
  status: "lanShare.fields.status",
  amount: "lanShare.fields.amount",
  discount: "payments.fields.discount",
  method: "payments.fields.method",
  reference: "payments.fields.reference",
  paid_at: "expenses.fields.paidOn",
  notes: "payments.fields.notes",
  title: "expenses.fields.title",
  category_id: "expenses.fields.category",
  payee: "expenses.fields.payee",
  supplier_id: "invoices.fields.supplier",
  issued_at: "invoices.fields.issuedOn",
  invoice_items: "invoices.fields.items",
  kind: "suppliers.fields.kind",
  name: "suppliers.fields.name",
  mobile: "suppliers.fields.mobile",
  user_id: "colleaguePayments.fields.colleague",
  "colleague_payments.kind": "colleaguePayments.fields.kind",
  started_at: "workHours.fields.start",
  ended_at: "workHours.fields.end",
  day: "workHours.fields.day",
  text: "lanShare.fields.text",
  private: "reminders.dialog.private",
  role: "lanShare.records.role",
  "roles.name": "roles.fields.name",
  description: "roles.fields.description",
  permissions: "roles.fields.permissions",
  city_id: "lanShare.fields.city",
  caries: "patients.teeth.findings.caries",
  filled: "patients.teeth.findings.filled",
  root_canal: "patients.teeth.findings.rootCanal",
  crown: "patients.teeth.findings.crown",
  mesial_tilt: "patients.teeth.position.mesialTilt",
  buccal_tilt: "patients.teeth.position.buccalTilt",
  depth: "lanShare.fields.toothDepth",
};

const YES_NO: Record<string, ParseKeys> = { "0": "lanShare.no", "1": "lanShare.yes" };

/** The stored codes that have names, by column or "table.column". */
const CODES: Record<string, Record<string, ParseKeys>> = {
  gender: { male: "patients.gender.male", female: "patients.gender.female" },
  status: { scheduled: "lanShare.scheduled", done: "appointments.status.done" },
  method: {
    cash: "payments.methods.cash",
    pos: "payments.methods.pos",
    cardToCard: "payments.methods.cardToCard",
    accountTransfer: "payments.methods.accountTransfer",
    bankTransfer: "payments.methods.bankTransfer",
    online: "payments.methods.online",
    cheque: "payments.methods.cheque",
    other: "payments.methods.other",
  },
  private: YES_NO,
  "patient_teeth.status": {
    present: "patients.teeth.status.present",
    implant: "patients.teeth.status.implant",
    missing: "patients.teeth.status.missing",
    absent: "patients.teeth.status.absent",
  },
  caries: YES_NO,
  filled: YES_NO,
  root_canal: YES_NO,
  crown: YES_NO,
  "patient_payments.kind": { payment: "payments.kinds.payment", refund: "payments.kinds.refund" },
  "colleague_payments.kind": {
    salary: "colleaguePayments.kinds.salary",
    advance: "colleaguePayments.kinds.advance",
    bonus: "colleaguePayments.kinds.bonus",
    share: "colleaguePayments.kinds.share",
    other: "colleaguePayments.kinds.other",
  },
  "suppliers.kind": {
    individual: "suppliers.kinds.individual",
    company: "suppliers.kinds.company",
    workshop: "suppliers.kinds.workshop",
  },
};

const ofField = <T,>(names: Record<string, T>, { table, field }: Conflict): T | undefined =>
  names[`${table}.${field}`] ?? names[field];

/** What was changed differently on this computer and another: one of the two values is chosen for both. */
export function LanConflictsDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useTranslation();
  const { data: conflicts, error: readError } = useConflicts(open);
  const [chooseError, setChooseError] = useState<RustMessage | null>(null);
  const error = chooseError ?? readError;

  function choose(conflict: Conflict, keepMine: boolean) {
    setChooseError(null);
    chooseConflict(conflict, keepMine).catch((e) => setChooseError(toRustMessage(e)));
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t("lanShare.conflicts.title")}</DialogTitle>
          <DialogDescription>{t("lanShare.conflicts.description")}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {conflicts?.length === 0 && <p className="text-sm text-muted-foreground">{t("lanShare.conflicts.empty")}</p>}
        <ul className="flex flex-col gap-3">
          {conflicts?.map((conflict) => (
            <ConflictRow
              key={[conflict.installationId, conflict.table, conflict.key, conflict.field].join("/")}
              conflict={conflict}
              onChoose={(keepMine) => choose(conflict, keepMine)}
            />
          ))}
        </ul>
      </DialogContent>
    </Dialog>
  );
}

function ConflictRow({ conflict, onChoose }: { conflict: Conflict; onChoose: (keepMine: boolean) => void }) {
  const { t } = useTranslation();
  const record = TABLES[conflict.table];
  return (
    <li className="flex flex-col gap-2 rounded-lg border p-3 text-sm">
      <p>
        <span className="font-medium">{[record && t(record), conflict.about].filter(Boolean).join(": ")}</span>
        <span className="text-muted-foreground"> · {t(ofField(FIELDS, conflict) ?? "lanShare.fields.other")}</span>
      </p>
      <div className="grid gap-2 sm:grid-cols-2">
        <Choice label={t("lanShare.conflicts.thisComputer")} conflict={conflict} value={conflict.mine} onClick={() => onChoose(true)} />
        <Choice label={conflict.computerName} conflict={conflict} value={conflict.theirs} onClick={() => onChoose(false)} />
      </div>
    </li>
  );
}

function Choice({
  label,
  conflict,
  value,
  onClick,
}: {
  label: string;
  conflict: Conflict;
  value: ConflictValue;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="flex min-w-0 flex-col gap-1 rounded-md border p-2 text-start transition-colors outline-none hover:bg-accent focus-visible:ring-3 focus-visible:ring-ring/50"
    >
      <span className="text-xs text-muted-foreground">{label}</span>
      <span className="wrap-break-word whitespace-pre-line">
        <Value conflict={conflict} value={value} />
      </span>
    </button>
  );
}

function Value({ conflict, value }: { conflict: Conflict; value: ConflictValue }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  switch (value.kind) {
    case "empty":
    case "deleted":
    case "kept":
      return t(`lanShare.values.${value.kind}`);
    case "money":
      return formatMoney(value.value);
    case "time":
      return formatDate(value.value, { dateStyle: "medium", timeStyle: "short" });
    case "day":
      return formatDate(new Date(`${value.value}T00:00:00`));
    case "role": {
      const { id, name } = value.value;
      return name || (id === MANAGER_ROLE || id === STAFF_ROLE ? t(`roles.${id}`) : id);
    }
    case "permissions":
      return value.value.map((permission) => t(`roles.permissions.${permission}`)).join("\n");
    case "items":
      return value.value
        .map(({ name, quantity, unit, unitPrice }) => `${name}: ${quantity} ${unit} × ${formatMoney(unitPrice)}`)
        .join("\n");
    case "number":
    case "text": {
      const code = String(value.value);
      const name = ofField(CODES, conflict)?.[code];
      if (name) return t(name);
      return conflict.field === "blood_type" ? (BLOOD_TYPE_SYMBOLS[code as keyof typeof BLOOD_TYPE_SYMBOLS] ?? code) : code;
    }
  }
}
