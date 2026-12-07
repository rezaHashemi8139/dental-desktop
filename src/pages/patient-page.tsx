import { useCallback, useState, type ReactNode } from "react";
import { getRouteApi, Link, useNavigate } from "@tanstack/react-router";
import {
  CalendarClockIcon,
  FileTextIcon,
  LoaderCircleIcon,
  PencilIcon,
  PlusIcon,
  ShieldAlertIcon,
  StethoscopeIcon,
  Trash2Icon,
  Undo2Icon,
  WalletIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { useAppointments } from "@/lib/appointments";
import { BLOOD_TYPE_SYMBOLS, formatFileNumber, getPatient, listLocalUsers, type LocalUser, type Patient } from "@/lib/patients";
import { listMedicalAlerts, removeMedicalAlert, type AlertSeverity, type MedicalAlert } from "@/lib/medical-alerts";
import type { PaymentKind } from "@/lib/payments";
import { cn } from "@/lib/utils";
import { AppointmentDialog } from "@/components/appointment-dialog";
import { AppointmentList } from "@/components/appointment-list";
import { MedicalAlertDialog } from "@/components/medical-alert-dialog";
import { PatientDialog } from "@/components/patient-dialog";
import {
  defaultDoctor,
  defaultPerformer,
  PATIENT_PAGE_CLASS,
  PatientBackLink,
  PatientPageStatus,
  usePatientData,
} from "@/components/patient-parts";
import { PaymentDialog } from "@/components/payment-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { TreatmentDialog } from "@/components/treatment-dialog";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

const patientRoute = getRouteApi("/app/patients/$patientId");

/** What is open over the page. */
type Open =
  | { kind: "edit" }
  | { kind: "treatment" }
  | { kind: "appointment" }
  | { kind: "payment"; paymentKind: PaymentKind }
  | { kind: "alert"; alert?: MedicalAlert }
  | { kind: "removeAlert"; alert: MedicalAlert };

/**
 * /patients/$patientId: one patient's details and medical alerts (shared with
 * every clinic, the most serious first), where treatments, payments, refunds and appointments
 * are recorded, with the way to their treatment record (every clinic) and their
 * financial record (this computer only).
 */
export function PatientPage() {
  const { t } = useTranslation();
  const session = useSession();
  const navigate = useNavigate();
  const { patientId } = patientRoute.useParams();
  const [open, setOpen] = useState<Open | null>(null);
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [patient, alerts, users] = await Promise.all([
        getPatient(patientId),
        listMedicalAlerts(patientId),
        listLocalUsers(),
      ]);
      return { patient, alerts, users };
    }, [patientId]),
  );

  if (!session) return null;
  if (error || !data?.patient) return <PatientPageStatus error={error} loading={!data} />;

  const { patient, alerts, users } = data;
  const name = `${patient.firstName} ${patient.lastName}`;
  const close = () => setOpen(null);
  const saved = () => {
    close();
    void reload();
  };

  return (
    <div className={PATIENT_PAGE_CLASS}>
      <PatientBackLink />
      <PatientDetails patient={patient} onEdit={can(session, "patients.edit") ? () => setOpen({ kind: "edit" }) : undefined} />

      <MedicalAlertsCard
        alerts={alerts}
        canChange={can(session, "patients.alerts")}
        onAdd={() => setOpen({ kind: "alert" })}
        onEdit={(alert) => setOpen({ kind: "alert", alert })}
        onRemove={(alert) => setOpen({ kind: "removeAlert", alert })}
      />

      {can(session, "appointments.view") && (
        <AppointmentsCard
          patientId={patient.id}
          users={users}
          onAdd={can(session, "appointments.create") ? () => setOpen({ kind: "appointment" }) : undefined}
        />
      )}

      <div className="grid gap-4 sm:grid-cols-2">
        {can(session, "treatments.view") && (
          <RecordCard
            icon={<StethoscopeIcon className="size-4 text-muted-foreground" />}
            title={t("patients.records.treatments.title")}
            description={t("patients.records.treatments.summary")}
            link={
              <Link to="/patients/$patientId/treatments" params={{ patientId }}>
                <FileTextIcon data-icon="inline-start" />
                {t("patients.records.treatments.open")}
              </Link>
            }
          >
            {can(session, "treatments.create") && (
              <Button onClick={() => setOpen({ kind: "treatment" })}>
                <PlusIcon data-icon="inline-start" />
                {t("treatments.add")}
              </Button>
            )}
          </RecordCard>
        )}
        {can(session, "finance.view") && (
          <RecordCard
            icon={<WalletIcon className="size-4 text-muted-foreground" />}
            title={t("patients.records.finance.title")}
            description={t("patients.records.finance.summary")}
            link={
              <Link to="/patients/$patientId/finance" params={{ patientId }}>
                <FileTextIcon data-icon="inline-start" />
                {t("patients.records.finance.open")}
              </Link>
            }
          >
            {can(session, "finance.record") && (
              <>
                <Button onClick={() => setOpen({ kind: "payment", paymentKind: "payment" })}>
                  <PlusIcon data-icon="inline-start" />
                  {t("payments.add")}
                </Button>
                <Button variant="outline" onClick={() => setOpen({ kind: "payment", paymentKind: "refund" })}>
                  <Undo2Icon data-icon="inline-start" />
                  {t("payments.addRefund")}
                </Button>
              </>
            )}
          </RecordCard>
        )}
      </div>

      <PatientDialog
        open={open?.kind === "edit"}
        onOpenChange={(next) => !next && close()}
        patient={patient}
        onSaved={(changed) => {
          close();
          // A corrected code gives the patient a new id.
          if (changed.id !== patient.id) navigate({ to: "/patients/$patientId", params: { patientId: changed.id }, replace: true });
          else void reload();
        }}
      />
      <TreatmentDialog
        open={open?.kind === "treatment"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        canChangeFee
        users={users}
        defaultPerformer={defaultPerformer(session, users)}
        onSaved={close}
      />
      <AppointmentDialog
        open={open?.kind === "appointment"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        users={users}
        defaultDoctor={defaultDoctor(session, users)}
        onSaved={close}
      />
      <PaymentDialog
        open={open?.kind === "payment"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        kind={open?.kind === "payment" ? open.paymentKind : "payment"}
        onSaved={close}
      />
      <MedicalAlertDialog
        open={open?.kind === "alert"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        alert={open?.kind === "alert" ? open.alert : undefined}
        onSaved={saved}
      />
      <RemoveAlertDialog alert={open?.kind === "removeAlert" ? open.alert : null} onClose={close} onRemoved={saved} />
    </div>
  );
}

/** One of the patient's records: what can be recorded in it here, and the way to the whole record. */
function RecordCard({
  icon,
  title,
  description,
  link,
  children,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  /** A <Link> to the record's page. */
  link: ReactNode;
  /** Buttons that record something in it, if the role allows any. */
  children?: ReactNode;
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          {icon}
          {title}
        </CardTitle>
        <CardDescription>{description}</CardDescription>
      </CardHeader>
      <CardContent className="mt-auto flex flex-wrap gap-2">
        {children}
        <Button asChild variant="outline">
          {link}
        </Button>
      </CardContent>
    </Card>
  );
}

/** The patient's appointments with this clinic from today on, and the way to book one (`onAdd`, if the role allows). */
function AppointmentsCard({ patientId, users, onAdd }: { patientId: string; users: LocalUser[]; onAdd?: () => void }) {
  const { t } = useTranslation();
  const [from] = useState(() => new Date().setHours(0, 0, 0, 0));
  const appointments = useAppointments({ from, to: Number.MAX_SAFE_INTEGER, patientId });
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle className="flex items-center gap-2">
              <CalendarClockIcon className="size-5 text-muted-foreground" />
              {t("appointments.title")}
            </CardTitle>
            <CardDescription>{t("appointments.patientDescription")}</CardDescription>
          </div>
          {onAdd && (
            <Button variant="outline" onClick={onAdd}>
              <PlusIcon data-icon="inline-start" />
              {t("appointments.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent>
        {appointments?.length ? (
          <AppointmentList appointments={appointments} users={users} view="patient" />
        ) : (
          <p className="text-sm text-muted-foreground">{t("appointments.empty")}</p>
        )}
      </CardContent>
    </Card>
  );
}

/** The patient's details, and the way to edit them (`onEdit`, if the role allows). */
function PatientDetails({ patient, onEdit }: { patient: Patient; onEdit?: () => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const genderLabel = patient.gender ? t(`patients.gender.${patient.gender}`) : null;
  const bloodTypeLabel = patient.bloodType ? BLOOD_TYPE_SYMBOLS[patient.bloodType] : null;
  // A plain date: shown as that day wherever the computer is.
  const birthDate = patient.birthDate ? formatDate(new Date(patient.birthDate), { dateStyle: "long", timeZone: "UTC" }) : null;
  const rows: { label: string; value: string | null; latin?: boolean }[] = [
    { label: t("patients.fields.fatherName"), value: patient.fatherName || null },
    { label: t("patients.fields.birthDate"), value: birthDate },
    { label: t("patients.fields.gender"), value: genderLabel },
    { label: t("patients.fields.bloodType"), value: bloodTypeLabel, latin: true },
    { label: t("patients.fields.phone"), value: patient.phone || null, latin: true },
    { label: t("patients.fields.landline"), value: patient.landline || null, latin: true },
    { label: t("patients.fields.email"), value: patient.email || null, latin: true },
    { label: t("patients.fields.address"), value: patient.address || null },
  ];

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle className="flex flex-wrap items-center gap-2">
              {patient.firstName} {patient.lastName}
              <SyncBadge state={patient.syncState} />
            </CardTitle>
            <CardDescription className="flex flex-wrap gap-x-4 gap-y-1">
              <span>
                {t("patients.fields.fileNumber")}: {formatFileNumber(patient.fileNumber, language.code)}
              </span>
              <span>
                {t("patients.fields.identityCode")}: <span dir="ltr">{patient.identity}</span>
              </span>
            </CardDescription>
          </div>
          {onEdit && (
            <Button variant="outline" onClick={onEdit}>
              <PencilIcon data-icon="inline-start" />
              {t("patients.edit")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {patient.syncState === "rejected" && (
          <Alert variant="destructive">
            <AlertDescription>{t("patients.sync.rejectedHint")}</AlertDescription>
          </Alert>
        )}
        <dl className="grid gap-x-6 gap-y-3 text-sm sm:grid-cols-2">
          {rows.map((row) => (
            <div key={row.label} className="flex flex-col gap-0.5">
              <dt className="text-xs text-muted-foreground">{row.label}</dt>
              {/* Latin text keeps its own direction but lines up with the rest. */}
              <dd
                dir={row.latin && row.value ? "ltr" : undefined}
                className={row.latin && row.value ? "break-all rtl:text-end" : "whitespace-pre-wrap"}
              >
                {row.value ?? <span className="text-muted-foreground">{t("patients.notGiven")}</span>}
              </dd>
            </div>
          ))}
        </dl>
        {patient.medicalNotes && (
          <Alert>
            <StethoscopeIcon />
            <AlertTitle>{t("patients.fields.medicalNotes")}</AlertTitle>
            <AlertDescription className="whitespace-pre-wrap">{patient.medicalNotes}</AlertDescription>
          </Alert>
        )}
      </CardContent>
    </Card>
  );
}

/** How each severity looks: the badge, and the edge of the alert's row. */
const SEVERITY_STYLES: Record<AlertSeverity, { badge: "destructive" | "secondary"; badgeClass?: string; edge: string }> = {
  critical: { badge: "destructive", edge: "border-s-destructive" },
  warning: {
    badge: "secondary",
    badgeClass: "bg-amber-100 text-amber-900 dark:bg-amber-950/60 dark:text-amber-200",
    edge: "border-s-amber-500",
  },
  // The blue of the "info" Alert (src/components/ui/alert.tsx).
  info: {
    badge: "secondary",
    badgeClass: "bg-sky-100 text-sky-900 dark:bg-sky-950/60 dark:text-sky-200",
    edge: "border-s-sky-500",
  },
};

/** What a doctor must know before treating the patient: their current alerts, changed only if the role allows (`canChange`). */
function MedicalAlertsCard({
  alerts,
  canChange,
  onAdd,
  onEdit,
  onRemove,
}: {
  alerts: MedicalAlert[];
  canChange: boolean;
  onAdd: () => void;
  onEdit: (alert: MedicalAlert) => void;
  onRemove: (alert: MedicalAlert) => void;
}) {
  const { t } = useTranslation();
  const critical = alerts.some((alert) => alert.severity === "critical");
  return (
    <Card className={cn(critical && "ring-destructive/50")}>
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle className="flex items-center gap-2">
              <ShieldAlertIcon className={cn("size-5", critical ? "text-destructive" : "text-muted-foreground")} />
              {t("patients.alerts.title")}
            </CardTitle>
            <CardDescription>{t("patients.alerts.description")}</CardDescription>
          </div>
          {canChange && (
            <Button variant="outline" onClick={onAdd}>
              <PlusIcon data-icon="inline-start" />
              {t("patients.alerts.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent>
        {alerts.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("patients.alerts.empty")}</p>
        ) : (
          <ul className="flex flex-col gap-2">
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
      </CardContent>
    </Card>
  );
}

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
  return (
    <li className={cn("flex items-start gap-3 rounded-lg border border-s-4 p-3 text-sm", style.edge)}>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant={style.badge} className={style.badgeClass}>
            {t(`patients.alerts.severities.${alert.severity}`)}
          </Badge>
          <Badge variant="outline">{t(`patients.alerts.categories.${alert.category}`)}</Badge>
          <span className="font-medium">{alert.title}</span>
          <SyncBadge state={alert.syncState} />
        </div>
        {alert.details && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{alert.details}</p>}
        {/* When only: who and where it was recorded is for the admin panel. */}
        <div className="text-xs text-muted-foreground">
          {t("patients.alerts.recordedOn", { date: formatDate(alert.recordedAt, { dateStyle: "medium" }) })}
        </div>
      </div>
      {canChange && (
        <>
          <Button variant="ghost" size="icon-sm" aria-label={t("patients.alerts.edit")} title={t("patients.alerts.edit")} onClick={onEdit}>
            <PencilIcon />
          </Button>
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-destructive"
            aria-label={t("patients.alerts.remove")}
            title={t("patients.alerts.remove")}
            onClick={onRemove}
          >
            <Trash2Icon />
          </Button>
        </>
      )}
    </li>
  );
}

/** Asks before removing an alert; the removal syncs, and the server keeps its history. */
function RemoveAlertDialog({
  alert,
  onClose,
  onRemoved,
}: {
  alert: MedicalAlert | null;
  onClose: () => void;
  onRemoved: () => void;
}) {
  const { t } = useTranslation();
  const [removing, setRemoving] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function confirm() {
    if (!alert) return;
    setRemoving(true);
    setError(null);
    try {
      await removeMedicalAlert(alert.entryId);
      onRemoved();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setRemoving(false);
    }
  }

  return (
    <Dialog
      open={alert !== null}
      onOpenChange={(next) => {
        if (next || removing) return;
        setError(null);
        onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("patients.alerts.removeDialog.title")}</DialogTitle>
          <DialogDescription>{t("patients.alerts.removeDialog.description", { title: alert?.title ?? "" })}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={removing}>
            {t("patients.dialog.cancel")}
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={removing}>
            {removing ? <LoaderCircleIcon className="animate-spin" /> : <Trash2Icon data-icon="inline-start" />}
            {removing ? t("patients.alerts.removeDialog.working") : t("patients.alerts.removeDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
