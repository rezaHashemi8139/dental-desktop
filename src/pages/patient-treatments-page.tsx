import { useCallback, useEffect, useState } from "react";
import { getRouteApi } from "@tanstack/react-router";
import { Building2Icon, LoaderCircleIcon, PencilIcon, PlusIcon, StethoscopeIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import {
  deleteTreatment,
  getPatient,
  listLocalUsers,
  listTreatments,
  patientHistory,
  type PatientHistory,
  type Treatment,
} from "@/lib/patients";
import { listTreatmentFees, type TreatmentFee } from "@/lib/treatment-fees";
import { typeRefusal } from "@/lib/treatment-types";
import { DiscountedAmount } from "@/components/discounted-amount";
import {
  canChangeFinancial,
  defaultPerformer,
  PATIENT_PAGE_CLASS,
  PatientBackLink,
  PatientPageStatus,
  PatientRecordHeader,
  TreatmentName,
  usePatientData,
  userNameIn,
  useTreatmentName,
} from "@/components/patient-parts";
import { SyncBadge } from "@/components/sync-badge";
import { TreatmentDialog } from "@/components/treatment-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

const treatmentsRoute = getRouteApi("/app/patients/$patientId/treatments");

type HistoryEntry = PatientHistory["treatments"][number];

/** The server's answer when it has never stored the patient: no clinic has treatments for them yet. */
const NOT_ON_SERVER = "patients.errors.historyNotFound";

/** What is open over the page. */
type Open = { kind: "treatment"; treatment?: Treatment } | { kind: "delete"; treatment: Treatment };

/** One line of the record: a treatment of this clinic, or one another clinic recorded. */
type RecordRow =
  | { kind: "thisClinic"; performedAt: number; treatment: Treatment }
  | { kind: "otherClinic"; performedAt: number; entry: HistoryEntry };

/**
 * /patients/$patientId/treatments: the patient's treatment record. This clinic's
 * treatments come from this computer, with who recorded them, on which computer,
 * and their fee; other clinics' come from the server (online only), with only
 * the clinic and the treating doctor.
 */
export function PatientTreatmentsPage() {
  const { t } = useTranslation();
  const session = useSession();
  const { patientId } = treatmentsRoute.useParams();
  const [open, setOpen] = useState<Open | null>(null);
  const withFees = can(session, "finance.view");
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [patient, treatments, users, fees] = await Promise.all([
        getPatient(patientId),
        listTreatments(patientId),
        listLocalUsers(),
        withFees ? listTreatmentFees(patientId) : null,
      ]);
      return { patient, treatments, users, fees: fees?.fees ?? [] };
    }, [patientId, withFees]),
  );
  const history = useOtherClinics(data?.patient?.identity, session?.online ?? false, can(session, "patients.history"));

  if (!session) return null;
  if (error || !data?.patient) return <PatientPageStatus backTo={patientId} error={error} loading={!data} />;

  const { patient, treatments, users, fees } = data;
  const userName = userNameIn(users);
  const feeOf = (treatment: Treatment) => fees.find((fee) => fee.treatmentId === treatment.id);
  const fromServer = history && "entries" in history ? history.entries : [];
  const serverEntry = (treatment: Treatment) => fromServer.find((entry) => entry.id === treatment.id);
  const rows: RecordRow[] = [
    ...treatments.map((treatment) => ({ kind: "thisClinic" as const, performedAt: treatment.performedAt, treatment })),
    ...fromServer
      .filter((entry) => !entry.thisClinic)
      .map((entry) => ({ kind: "otherClinic" as const, performedAt: entry.performedAt, entry })),
  ].sort((a, b) => b.performedAt - a.performedAt);

  const edited = open?.kind === "treatment" ? open.treatment : undefined;
  const editedFee = edited && feeOf(edited);
  const close = () => setOpen(null);
  const saved = () => {
    close();
    void reload();
  };

  return (
    <div className={PATIENT_PAGE_CLASS}>
      <PatientBackLink patientId={patientId} />
      <PatientRecordHeader
        icon={<StethoscopeIcon className="size-4 text-muted-foreground" />}
        title={t("patients.records.treatments.title")}
        description={t("patients.records.treatments.description")}
        patient={patient}
        actions={
          can(session, "treatments.create") && (
            <Button onClick={() => setOpen({ kind: "treatment" })}>
              <PlusIcon data-icon="inline-start" />
              {t("treatments.add")}
            </Button>
          )
        }
      />

      <Card>
        <CardHeader>
          <CardTitle>{t("treatments.title")}</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {history === null ? (
            <p className="flex items-center gap-2 text-sm text-muted-foreground">
              <LoaderCircleIcon className="size-4 animate-spin" />
              {t("patients.history.loading")}
            </p>
          ) : (
            "error" in history && (
              <Alert>
                <AlertDescription>{translateMessage(history.error)}</AlertDescription>
              </Alert>
            )
          )}
          {rows.length === 0 ? (
            history !== null && <p className="text-sm text-muted-foreground">{t("patients.history.empty")}</p>
          ) : (
            <ul className="flex flex-col divide-y rounded-lg border">
              {rows.map((row) =>
                row.kind === "thisClinic" ? (
                  <ThisClinicRow
                    key={row.treatment.id}
                    treatment={row.treatment}
                    server={serverEntry(row.treatment)}
                    fee={feeOf(row.treatment)}
                    performer={userName(row.treatment.performedBy)}
                    recorder={userName(row.treatment.recordedBy)}
                    onEdit={can(session, "treatments.edit") ? () => setOpen({ kind: "treatment", treatment: row.treatment }) : undefined}
                    onDelete={can(session, "treatments.delete") ? () => setOpen({ kind: "delete", treatment: row.treatment }) : undefined}
                  />
                ) : (
                  <OtherClinicRow key={row.entry.id} entry={row.entry} />
                ),
              )}
            </ul>
          )}
        </CardContent>
      </Card>

      <TreatmentDialog
        open={open?.kind === "treatment"}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={`${patient.firstName} ${patient.lastName}`}
        treatment={edited}
        fee={editedFee}
        canChangeFee={!editedFee || canChangeFinancial(session, editedFee.recordedBy)}
        users={users}
        defaultPerformer={defaultPerformer(session, users)}
        onSaved={saved}
      />
      <DeleteTreatmentDialog treatment={open?.kind === "delete" ? open.treatment : null} onClose={close} onDeleted={saved} />
    </div>
  );
}

/**
 * The patient's treatments in every clinic, from the server: read once per visit,
 * as the server logs every look. Null while loading; an error if offline or the
 * server could not be asked; none if the role may not see them (`allowed`).
 */
function useOtherClinics(identity: string | undefined, online: boolean, allowed: boolean) {
  const [history, setHistory] = useState<{ entries: HistoryEntry[] } | { error: RustMessage } | null>(null);

  useEffect(() => {
    if (!identity || !online || !allowed) return;
    let current = true;
    patientHistory({ identity }).then(
      (result) => current && setHistory({ entries: result.treatments }),
      (e) => {
        if (!current) return;
        const message = toRustMessage(e);
        setHistory(message.key === NOT_ON_SERVER ? { entries: [] } : { error: message });
      },
    );
    return () => {
      current = false;
    };
  }, [identity, online, allowed]);

  if (!allowed) return { entries: [] };
  return history ?? (online ? null : { error: { key: "patients.errors.historyNeedsServer" } });
}

/** "Name, city" of the clinic that recorded a treatment, as the server gives it. */
function useClinicLabel() {
  const { t } = useTranslation();
  return (entry: HistoryEntry) =>
    entry.clinicCity ? t("patients.history.clinic", { name: entry.clinicName, city: entry.clinicCity }) : entry.clinicName;
}

function ThisClinicRow({
  treatment,
  server,
  fee,
  performer,
  recorder,
  onEdit,
  onDelete,
}: {
  treatment: Treatment;
  /** The same treatment as the server has it, for the clinic's name; none offline or until synced. */
  server?: HistoryEntry;
  fee?: TreatmentFee;
  /** The treating doctor, if they logged in on this computer. */
  performer: string | null;
  /** Who recorded it, if known here. */
  recorder: string | null;
  /** Absent when the role may not edit treatments. */
  onEdit?: () => void;
  /** Absent when the role may not delete treatments. */
  onDelete?: () => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const clinicLabel = useClinicLabel();
  const doctor = performer ?? (server?.performedByName || null);
  const refusal = treatment.syncState === "rejected" ? typeRefusal(treatment.rejectedReason) : undefined;
  return (
    <li className="flex items-start gap-3 p-3 text-sm">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <TreatmentName treatment={treatment} />
          {treatment.tooth && <Badge variant="secondary">{t("treatments.toothLabel", { tooth: treatment.tooth })}</Badge>}
          {/* Recorded before types existed and not on the server yet: it needs one to get there. */}
          {!treatment.treatmentTypeId && treatment.syncState !== "synced" && (
            <Badge variant="destructive">{t("treatments.needsType")}</Badge>
          )}
          <SyncBadge state={treatment.syncState} />
        </div>
        {refusal && <p className="text-xs text-destructive">{t(refusal)}</p>}
        <div className="text-xs text-muted-foreground">
          {formatDate(treatment.performedAt)}
          {doctor && <span> · {t("treatments.performedBy", { name: doctor })}</span>}
        </div>
        <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          <Building2Icon className="size-3.5" />
          {server && clinicLabel(server)}
          <Badge variant="outline">{t("patients.records.treatments.thisClinic")}</Badge>
        </div>
        <div className="text-xs text-muted-foreground">
          {t("treatments.recordedBy", { name: recorder ?? t("treatments.unknown") })} ·{" "}
          {t("treatments.computer", { name: treatment.recordedInstallationName || t("treatments.unknown") })}
        </div>
        {treatment.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{treatment.notes}</p>}
      </div>
      {fee && (
        <span title={t("treatments.fields.fee")}>
          <DiscountedAmount before={fee.amount} discount={fee.discount} total={fee.total} className="font-semibold" />
        </span>
      )}
      {onEdit && (
        <Button variant="ghost" size="icon-sm" aria-label={t("treatments.edit")} title={t("treatments.edit")} onClick={onEdit}>
          <PencilIcon />
        </Button>
      )}
      {onDelete && (
        <Button
          variant="ghost"
          size="icon-sm"
          className="text-destructive"
          aria-label={t("treatments.delete")}
          title={t("treatments.delete")}
          onClick={onDelete}
        >
          <Trash2Icon />
        </Button>
      )}
    </li>
  );
}

/** A treatment another clinic recorded: who recorded it and its fee stay with that clinic. */
function OtherClinicRow({ entry }: { entry: HistoryEntry }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const clinicLabel = useClinicLabel();
  return (
    <li className="flex flex-col gap-1 p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{entry.treatmentTypeName || entry.procedure}</span>
        {entry.treatmentTypeName && entry.procedure && <span className="text-muted-foreground">{entry.procedure}</span>}
        {entry.tooth && <Badge variant="secondary">{t("treatments.toothLabel", { tooth: entry.tooth })}</Badge>}
      </div>
      <div className="text-xs text-muted-foreground">
        {formatDate(entry.performedAt)}
        {entry.performedByName && <span> · {t("treatments.performedBy", { name: entry.performedByName })}</span>}
      </div>
      <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <Building2Icon className="size-3.5" />
        {clinicLabel(entry)}
      </div>
      {entry.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{entry.notes}</p>}
    </li>
  );
}

/** Asks before deleting a treatment; the deletion syncs to the clinic's other computers. */
function DeleteTreatmentDialog({
  treatment,
  onClose,
  onDeleted,
}: {
  treatment: Treatment | null;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const { t } = useTranslation();
  const treatmentName = useTreatmentName();
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function confirm() {
    if (!treatment) return;
    setDeleting(true);
    setError(null);
    try {
      await deleteTreatment(treatment.id);
      onDeleted();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setDeleting(false);
    }
  }

  return (
    <Dialog
      open={treatment !== null}
      onOpenChange={(next) => {
        if (next || deleting) return;
        setError(null);
        onClose();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("treatments.deleteDialog.title")}</DialogTitle>
          <DialogDescription>{t("treatments.deleteDialog.description", { procedure: treatment ? treatmentName(treatment).title : "" })}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={onClose} disabled={deleting}>
            {t("patients.dialog.cancel")}
          </Button>
          <Button variant="destructive" onClick={confirm} disabled={deleting}>
            {deleting ? <LoaderCircleIcon className="animate-spin" /> : <Trash2Icon data-icon="inline-start" />}
            {deleting ? t("treatments.deleteDialog.working") : t("treatments.deleteDialog.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
