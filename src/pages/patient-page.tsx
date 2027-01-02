import { Fragment, lazy, Suspense, useCallback, useId, useLayoutEffect, useState, type ReactNode } from "react";
import { getRouteApi, useNavigate } from "@tanstack/react-router";
import {
  CalendarIcon,
  LoaderCircleIcon,
  MailIcon,
  MapPinIcon,
  PencilIcon,
  ShieldPlusIcon,
  Trash2Icon,
  TriangleAlertIcon,
  UserIcon,
  VenusAndMarsIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, canAny, useSession } from "@/auth/store";
import { localIsoDate, useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  BLOOD_TYPE_SYMBOLS,
  deleteTreatment,
  formatFileNumber,
  getPatient,
  listLocalUsers,
  type Patient,
  type Treatment,
} from "@/lib/patients";
import { listMedicalAlerts, removeMedicalAlert, type MedicalAlert } from "@/lib/medical-alerts";
import { ageInYears, isWideLayout, workColumns, type WorkSection } from "@/lib/patient-page";
import { deletePayment, type Payment, type PaymentKind } from "@/lib/payments";
import type { TreatmentFee } from "@/lib/treatment-fees";
import { cn } from "@/lib/utils";
import { AppointmentDialog } from "@/components/appointment-dialog";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import { MedicalAlertDialog } from "@/components/medical-alert-dialog";
import { OtherClinicsDialog } from "@/components/other-clinics-dialog";
import { PatientDialog } from "@/components/patient-dialog";
import { PatientMedicalCard } from "@/components/patient-medical-card";
import {
  canChangeFinancial,
  CollapsibleBody,
  defaultDoctor,
  defaultPerformer,
  DisclosureChevron,
  LoadingLine,
  PatientBackLink,
  PatientPageStatus,
  usePatientData,
  useTreatmentName,
} from "@/components/patient-parts";
import {
  AppointmentsSection,
  FinanceSection,
  TreatmentsSection,
} from "@/components/patient-work-sections";
import { PaymentDialog } from "@/components/payment-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { TreatmentDialog } from "@/components/treatment-dialog";
import { CloseVisitLink } from "@/pages/close-visit-page";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

/** Loaded when its tab is opened: it brings the 3D library. */
const PatientTeeth = lazy(() => import("@/components/patient-teeth").then((module) => ({ default: module.PatientTeeth })));

const patientRoute = getRouteApi("/app/patients/$patientId");

/** What is open over the page. */
type Open =
  | { kind: "edit" }
  | { kind: "treatment"; treatment?: Treatment; fee?: TreatmentFee }
  | { kind: "otherClinics" }
  | { kind: "appointment" }
  | { kind: "payment"; paymentKind: PaymentKind; payment?: Payment }
  | { kind: "delete"; request: ConfirmRequest }
  | { kind: "alert"; alert?: MedicalAlert }
  | { kind: "removeAlert"; alert: MedicalAlert };

type PatientTab = "record" | "teeth";

/** What the user opened and paged on a patient's page. */
interface PatientView {
  tab: PatientTab;
  detailsOpen: boolean;
  alertsOpen: boolean;
  treatmentsPage: number;
  financePage: number;
}

/** Every patient page opens on the record with both disclosures closed, on the first page of each list (D-025, D-027). */
const INITIAL_VIEW: PatientView = { tab: "record", detailsOpen: false, alertsOpen: false, treatmentsPage: 1, financePage: 1 };

/**
 * The view of the patient shown (`patientId`, undefined while none is): kept while their page stays open
 * (syncs, saves, dialogs), back to INITIAL_VIEW whenever another patient is shown, and never stored anywhere
 * (D-025, AC-83, AC-115). The route keeps this component when only the patient changes, so the view remembers
 * whose it is; `keepFor` carries it to the patient's new id after an identity code correction (AC-22).
 */
function usePatientView(patientId: string | undefined) {
  const [state, setState] = useState({ patientIds: patientId ? [patientId] : [], view: INITIAL_VIEW });
  if (patientId && !state.patientIds.includes(patientId)) setState({ patientIds: [patientId], view: INITIAL_VIEW });
  const view = patientId && state.patientIds.includes(patientId) ? state.view : INITIAL_VIEW;
  const update = (change: Partial<PatientView>) =>
    setState((previous) => ({ ...previous, view: { ...previous.view, ...change } }));
  const keepFor = (newId: string) =>
    setState((previous) => ({ ...previous, patientIds: [...previous.patientIds, newId] }));
  return { view, update, keepFor };
}

/**
 * Whether the page is wide enough for two columns (D-022), from its own width: a callback ref for the
 * page's element and the answer. Measured before the first paint, so the layout never flips on screen.
 */
function useWideLayout() {
  const [element, setElement] = useState<HTMLElement | null>(null);
  const [wide, setWide] = useState(false);
  useLayoutEffect(() => {
    if (!element) return;
    const update = () =>
      setWide(isWideLayout(element.clientWidth, parseFloat(getComputedStyle(document.documentElement).fontSize)));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(element);
    return () => observer.disconnect();
  }, [element]);
  return [setElement, wide] as const;
}

/**
 * /patients/$patientId: one patient: who they are, their medical alerts (shared with every clinic, the most
 * serious first), and the work on them in this clinic: appointments, their treatment record and their financial
 * record on this computer, each with what can be recorded there, laid out in the role's order (D-022, AC-73).
 */
export function PatientPage() {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const treatmentName = useTreatmentName();
  const session = useSession();
  const navigate = useNavigate();
  const { patientId } = patientRoute.useParams();
  const [open, setOpen] = useState<Open | null>(null);
  // Bumped after a treatment or payment is saved or deleted here, so the treatments and finance sections read again.
  const [recordsRevision, setRecordsRevision] = useState(0);
  const [pageRef, wide] = useWideLayout();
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
  const { view, update, keepFor } = usePatientView(data?.patient?.id);

  if (!session) return null;
  if (error || !data?.patient) return <PatientPageStatus error={error} loading={!data} />;

  const { patient, alerts, users } = data;
  const name = `${patient.firstName} ${patient.lastName}`;
  const close = () => setOpen(null);
  const saved = () => {
    close();
    void reload();
  };
  const recordChanged = () => {
    close();
    setRecordsRevision((revision) => revision + 1);
  };
  const recordAdded = () => {
    recordChanged();
    update({ treatmentsPage: 1, financePage: 1 });
  };
  const editTreatment = (treatment: Treatment, fee?: TreatmentFee) => setOpen({ kind: "treatment", treatment, fee });
  const askDeleteTreatment = (treatment: Treatment) =>
    setOpen({
      kind: "delete",
      request: {
        title: t("treatments.deleteDialog.title"),
        description: t("treatments.deleteDialog.description", { procedure: treatmentName(treatment).title }),
        confirm: t("treatments.deleteDialog.confirm"),
        action: () => deleteTreatment(treatment.id),
      },
    });
  const askDeletePayment = (payment: Payment) =>
    setOpen({
      kind: "delete",
      request: {
        title: t(payment.kind === "refund" ? "payments.deleteDialog.refundTitle" : "payments.deleteDialog.title"),
        description: t("payments.deleteDialog.description", {
          amount: formatMoney(payment.amount),
          date: formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" }),
        }),
        confirm: t("payments.deleteDialog.confirm"),
        action: () => deletePayment(payment.id),
      },
    });
  const access = {
    appointments: can(session, "appointments.view"),
    treatments: can(session, "treatments.view"),
    finance: can(session, "finance.view"),
    financeRecord: can(session, "finance.record"),
    treatmentsCreate: can(session, "treatments.create"),
  };
  const canEditTreatments = can(session, "treatments.edit");
  const openTreatment = open?.kind === "treatment" ? open : undefined;
  const openPayment = open?.kind === "payment" ? open : undefined;
  // One main action per page: "new treatment" when the role has it, otherwise "record payment".
  const treatmentIsPrimary = access.treatments && access.treatmentsCreate;
  const sections: Record<WorkSection, ReactNode> = {
    appointments: (
      <AppointmentsSection
        patientId={patient.id}
        users={users}
        onAdd={can(session, "appointments.create") ? () => setOpen({ kind: "appointment" }) : undefined}
      />
    ),
    treatments: (
      <TreatmentsSection
        patientId={patient.id}
        users={users}
        revision={recordsRevision}
        page={view.treatmentsPage}
        onPageChange={(page) => update({ treatmentsPage: page })}
        withFees={access.finance}
        onAdd={access.treatmentsCreate ? () => setOpen({ kind: "treatment" }) : undefined}
        onEdit={canEditTreatments ? editTreatment : undefined}
        onDelete={can(session, "treatments.delete") ? askDeleteTreatment : undefined}
        onOtherClinics={can(session, "patients.history") ? () => setOpen({ kind: "otherClinics" }) : undefined}
        isPrimary={treatmentIsPrimary}
      />
    ),
    finance: (
      <FinanceSection
        patientId={patient.id}
        users={users}
        revision={recordsRevision}
        page={view.financePage}
        onPageChange={(page) => update({ financePage: page })}
        onPayment={access.financeRecord ? () => setOpen({ kind: "payment", paymentKind: "payment" }) : undefined}
        onRefund={access.financeRecord ? () => setOpen({ kind: "payment", paymentKind: "refund" }) : undefined}
        isPrimary={!treatmentIsPrimary}
        onEditFee={canEditTreatments ? editTreatment : undefined}
        canChangePayment={(payment) => canChangeFinancial(session, payment.recordedBy)}
        onEditPayment={(payment) => setOpen({ kind: "payment", paymentKind: payment.kind, payment })}
        onDeletePayment={askDeletePayment}
      />
    ),
  };
  // The sections are rendered in the order they are seen, so Tab and screen readers follow the screen (AC-34).
  const columns = workColumns(access, wide);
  const canSeeTeeth = can(session, "patients.teeth");

  return (
    // Keyed by patient: another patient's page starts fresh, with no motion from the previous one (AC-106).
    <div key={patient.id} ref={pageRef} data-page-align="top" className="flex w-full max-w-7xl flex-col gap-3">
      <PatientBackLink />
      <PatientDetails
        patient={patient}
        detailsOpen={view.detailsOpen}
        onDetailsToggle={() => update({ detailsOpen: !view.detailsOpen })}
        onEdit={can(session, "patients.edit") ? () => setOpen({ kind: "edit" }) : undefined}
        closeVisit={
          canAny(session, ["treatments.create", "finance.record", "appointments.create"]) ? (
            <CloseVisitLink patientId={patient.id} primary={can(session, "treatments.create") && access.financeRecord} />
          ) : undefined
        }
      />

      <Tabs value={canSeeTeeth ? view.tab : "record"} onValueChange={(tab) => update({ tab: tab as PatientTab })} className="gap-3">
        {canSeeTeeth && (
          <TabsList data-guide={t("guide.patient.tabs")} data-guide-title={t("guide.titles.tabs")}>
            <TabsTrigger value="record">{t("patients.tabs.record")}</TabsTrigger>
            <TabsTrigger value="teeth">{t("patients.tabs.teeth")}</TabsTrigger>
          </TabsList>
        )}
        <TabsContent value="record" className="flex flex-col gap-3">
          <PatientMedicalCard
            alerts={alerts}
            notes={patient.medicalNotes}
            bloodType={patient.bloodType ? BLOOD_TYPE_SYMBOLS[patient.bloodType] : null}
            wide={wide}
            open={view.alertsOpen}
            canChange={can(session, "patients.alerts")}
            onToggle={() => update({ alertsOpen: !view.alertsOpen })}
            onAdd={() => setOpen({ kind: "alert" })}
            onEdit={(alert) => setOpen({ kind: "alert", alert })}
            onRemove={(alert) => setOpen({ kind: "removeAlert", alert })}
          />

          {columns.length > 0 &&
            (wide ? (
              // Two equal columns, aligned at the top, never stretched to each other (AC-80).
              <div className="grid grid-cols-2 items-start gap-3">
                {columns.map((column) => (
                  <div key={column.join()} className={cn("flex min-w-0 flex-col gap-3", columns.length === 1 && "col-span-2")}>
                    {column.map((section) => (
                      <Fragment key={section}>{sections[section]}</Fragment>
                    ))}
                  </div>
                ))}
              </div>
            ) : (
              <div className="flex flex-col gap-3">
                {columns[0].map((section) => (
                  <Fragment key={section}>{sections[section]}</Fragment>
                ))}
              </div>
            ))}
        </TabsContent>
        {canSeeTeeth && (
          <TabsContent value="teeth">
            <Suspense fallback={<LoadingLine />}>
              <PatientTeeth patientId={patient.id} wide={wide} readOnly={!can(session, "patients.teethEdit")} />
            </Suspense>
          </TabsContent>
        )}
      </Tabs>

      <PatientDialog
        open={open?.kind === "edit"}
        onOpenChange={(next) => !next && close()}
        patient={patient}
        onSaved={(changed) => {
          close();
          // A corrected code gives the patient a new id; the page keeps what the user opened (AC-22).
          if (changed.id !== patient.id) {
            keepFor(changed.id);
            navigate({ to: "/patients/$patientId", params: { patientId: changed.id }, replace: true });
          } else void reload();
        }}
      />
      <TreatmentDialog
        open={openTreatment !== undefined}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        treatment={openTreatment?.treatment}
        fee={openTreatment?.fee}
        canChangeFee={!openTreatment?.fee || canChangeFinancial(session, openTreatment.fee.recordedBy)}
        users={users}
        defaultPerformer={defaultPerformer(session, users)}
        onSaved={openTreatment?.treatment ? recordChanged : recordAdded}
      />
      <OtherClinicsDialog
        open={open?.kind === "otherClinics"}
        onOpenChange={(next) => !next && close()}
        identity={patient.identity}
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
        open={openPayment !== undefined}
        onOpenChange={(next) => !next && close()}
        patientId={patient.id}
        patientName={name}
        payment={openPayment?.payment}
        kind={openPayment?.paymentKind ?? "payment"}
        onSaved={openPayment?.payment ? recordChanged : recordAdded}
      />
      <ConfirmDialog request={open?.kind === "delete" ? open.request : null} onClose={close} onDone={recordChanged} />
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

/**
 * Who the patient is (D-016, D-035): name, identifiers and phones, the way to edit them (`onEdit`, if the role
 * allows) and, folded away, their other details. No medical alert is shown here.
 */
function PatientDetails({
  patient,
  detailsOpen,
  onDetailsToggle,
  onEdit,
  closeVisit,
}: {
  patient: Patient;
  detailsOpen: boolean;
  onDetailsToggle: () => void;
  onEdit?: () => void;
  /** The way into closing a visit, for roles that record any of its parts. */
  closeVisit?: ReactNode;
}) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const identifiers: { label: string; value: string | null; latin?: boolean }[] = [
    { label: t("patients.fields.fileNumber"), value: formatFileNumber(patient.fileNumber, language.code) },
    { label: t("patients.fields.identityCode"), value: patient.identity, latin: true },
    { label: t("patients.fields.phone"), value: patient.phone || null, latin: true },
    { label: t("patients.fields.landline"), value: patient.landline || null, latin: true },
  ];

  return (
    <Card size="sm" data-guide={t("guide.patient.details")} data-guide-title={`${patient.firstName} ${patient.lastName}`}>
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-0.5">
            <h2 className="flex flex-wrap items-center gap-2 text-xl/7 font-semibold">
              <span dir="auto" className="[overflow-wrap:anywhere]">
                {patient.firstName} {patient.lastName}
              </span>
              {patient.birthDate && (
                <span className="text-sm font-normal text-muted-foreground">
                  {t("patients.age", {
                    age: ageInYears(patient.birthDate, localIsoDate(Date.now())).toLocaleString(language.code),
                  })}
                </span>
              )}
              <SyncBadge state={patient.syncState} />
            </h2>
            <dl className="flex flex-wrap gap-x-5 gap-y-0.5 text-sm">
              {identifiers.map((row) => (
                <div key={row.label} className="flex gap-1">
                  <dt className="text-muted-foreground">{row.label}:</dt>
                  {row.value ? (
                    <dd dir={row.latin ? "ltr" : undefined} className="font-medium">
                      {row.value}
                    </dd>
                  ) : (
                    <dd className="text-muted-foreground">{t("patients.notGiven")}</dd>
                  )}
                </div>
              ))}
            </dl>
          </div>
          <div className="flex flex-wrap gap-2">
            {closeVisit}
            {onEdit && (
              <Button variant="outline" onClick={onEdit} data-guide={t("guide.patient.edit")}>
                <PencilIcon data-icon="inline-start" />
                {t("patients.edit")}
              </Button>
            )}
          </div>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {patient.syncState === "rejected" && (
          <Alert variant="destructive">
            <TriangleAlertIcon />
            <AlertDescription>{t("patients.sync.rejectedHint")}</AlertDescription>
          </Alert>
        )}
        <OtherDetails patient={patient} open={detailsOpen} onToggle={onDetailsToggle} />
      </CardContent>
    </Card>
  );
}

/** The patient's other details as a disclosure (D-021), closed on every page opening. */
function OtherDetails({ patient, open, onToggle }: { patient: Patient; open: boolean; onToggle: () => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const bodyId = useId();
  // A plain date: shown as that day wherever the computer is.
  const birthDate = patient.birthDate ? formatDate(new Date(patient.birthDate), { dateStyle: "long", timeZone: "UTC" }) : null;
  const fields: { key: string; icon: LucideIcon; label: string; value: string | null; className?: string; latin?: boolean }[] = [
    { key: "father", icon: UserIcon, label: t("patients.fields.fatherName"), value: patient.fatherName || null },
    { key: "birth", icon: CalendarIcon, label: t("patients.fields.birthDate"), value: birthDate },
    {
      key: "gender",
      icon: VenusAndMarsIcon,
      label: t("patients.fields.gender"),
      value: patient.gender ? t(`patients.gender.${patient.gender}`) : null,
    },
    {
      key: "supplementaryInsurance",
      icon: ShieldPlusIcon,
      label: t("patients.fields.supplementaryInsurance"),
      value: patient.supplementaryInsurance || null,
    },
    { key: "email", icon: MailIcon, label: t("patients.fields.email"), value: patient.email || null, className: "basis-full", latin: true },
    {
      key: "address",
      icon: MapPinIcon,
      label: t("patients.fields.address"),
      value: patient.address || null,
      className: "basis-full @min-[47.5rem]:col-start-3 @min-[47.5rem]:row-span-3 @min-[47.5rem]:row-start-1",
    },
  ];
  // Nothing to open for: the closed line says so (AC-86).
  const allEmpty = fields.every((field) => !field.value);
  const emptyHint = allEmpty && !open;

  return (
    <div className="@container border-t pt-2">
      <h3>
        <button
          type="button"
          aria-expanded={open}
          aria-controls={bodyId}
          onClick={onToggle}
          data-guide={t("guide.patient.otherDetails")}
          data-guide-title={t("patients.otherDetailsTitle")}
          className="-ms-2 inline-flex h-7 max-w-full items-center gap-1.5 rounded-lg border border-transparent px-2 text-sm font-medium outline-none hover:bg-muted focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
        >
          <span>
            {t("patients.otherDetailsTitle")}
            {emptyHint && ":"}
          </span>
          {emptyHint && <span className="font-normal text-muted-foreground">{t("patients.notGiven")}</span>}
          <DisclosureChevron open={open} />
        </button>
      </h3>
      <CollapsibleBody id={bodyId} open={open}>
        <dl className="flex flex-wrap gap-x-6 gap-y-0.5 pt-1 text-sm @min-[47.5rem]:grid @min-[47.5rem]:grid-flow-col @min-[47.5rem]:grid-cols-[minmax(0,max-content)_minmax(0,max-content)_minmax(14rem,1fr)] @min-[47.5rem]:grid-rows-3 @min-[47.5rem]:gap-x-8">
          {fields.map((field) => (
            <div key={field.key} className={cn("flex min-w-0 gap-1.5", field.className)}>
              <dt className="flex shrink-0 items-start gap-1.5 text-muted-foreground">
                <field.icon className="mt-1 size-3.5" />
                {field.label}:
              </dt>
              {field.value ? (
                <dd
                  dir={field.latin ? "ltr" : "auto"}
                  className="min-w-0 font-medium whitespace-pre-wrap [overflow-wrap:anywhere]"
                >
                  {field.value}
                </dd>
              ) : (
                <dd className="text-muted-foreground">{t("patients.notGiven")}</dd>
              )}
            </div>
          ))}
        </dl>
      </CollapsibleBody>
    </div>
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
