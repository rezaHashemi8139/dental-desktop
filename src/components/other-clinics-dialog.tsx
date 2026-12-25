import { useEffect, useState } from "react";
import { Building2Icon, LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { usePageSize } from "@/lib/page-size";
import { clampPage, pageRows, PATIENT_PAGE_SIZE } from "@/lib/patient-page";
import { patientHistory, type PatientHistory } from "@/lib/patients";
import { ListPagination } from "@/components/list-pagination";
import { ToothBadge } from "@/components/tooth-mark";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

type HistoryEntry = PatientHistory["treatments"][number];

/** The server's answer when it has never stored the patient: no clinic has treatments for them yet. */
const NOT_ON_SERVER = "patients.errors.historyNotFound";

/**
 * The patient's treatments in other clinics, from the server (online only), a page at a time. Read only.
 * Opened from the patient page, for roles with `patients.history`.
 */
export function OtherClinicsDialog({
  open,
  onOpenChange,
  identity,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  identity: string;
}) {
  const { t } = useTranslation();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Building2Icon className="size-5 text-muted-foreground" />
            {t("patients.history.otherClinics")}
          </DialogTitle>
          <DialogDescription>{t("patients.history.otherClinicsDescription")}</DialogDescription>
        </DialogHeader>
        {/* Read once each time the dialog opens, as the server logs every look. */}
        {open && <OtherClinicsList identity={identity} />}
      </DialogContent>
    </Dialog>
  );
}

function OtherClinicsList({ identity }: { identity: string }) {
  const { t } = useTranslation();
  const online = useSession()?.online ?? false;
  const [entries, setEntries] = useState<HistoryEntry[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = usePageSize("otherClinics");

  useEffect(() => {
    if (!online) return;
    let current = true;
    patientHistory({ identity }).then(
      (history) => current && setEntries(history.treatments.filter((entry) => !entry.thisClinic)),
      (e) => {
        if (!current) return;
        const message = toRustMessage(e);
        if (message.key === NOT_ON_SERVER) setEntries([]);
        else setError(message);
      },
    );
    return () => {
      current = false;
    };
  }, [identity, online]);

  if (!entries) {
    const problem = error ?? (online ? null : { key: "patients.errors.historyNeedsServer" });
    return problem ? (
      <Alert>
        <AlertDescription>{translateMessage(problem)}</AlertDescription>
      </Alert>
    ) : (
      <p className="flex items-center gap-2 text-sm text-muted-foreground">
        <LoaderCircleIcon className="size-4 animate-spin" />
        {t("patients.history.loading")}
      </p>
    );
  }
  if (entries.length === 0) return <p className="text-sm text-muted-foreground">{t("patients.history.otherClinicsEmpty")}</p>;

  const shownPage = clampPage(page, entries.length, pageSize);
  const shown = pageRows(entries, shownPage, pageSize);
  return (
    <>
      <ul className="flex flex-col divide-y rounded-lg border">
        {shown.map((entry) => (
          <OtherClinicRow key={entry.id} entry={entry} />
        ))}
      </ul>
      {entries.length > PATIENT_PAGE_SIZE && (
        <ListPagination
          page={shownPage}
          pageSize={pageSize}
          total={entries.length}
          shown={shown.length}
          onPageChange={setPage}
          onPageSizeChange={setPageSize}
        />
      )}
    </>
  );
}

/** A treatment another clinic recorded: who recorded it and its fee stay with that clinic. */
function OtherClinicRow({ entry }: { entry: HistoryEntry }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <li className="flex flex-col gap-1 p-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-medium">{entry.treatmentTypeName || entry.procedure}</span>
        {entry.treatmentTypeName && entry.procedure && <span className="text-muted-foreground">{entry.procedure}</span>}
        {entry.tooth && <ToothBadge code={entry.tooth} />}
      </div>
      <div className="text-xs text-muted-foreground">
        {formatDate(entry.performedAt)}
        {entry.performedByName && <span> · {t("treatments.performedBy", { name: entry.performedByName })}</span>}
      </div>
      <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
        <Building2Icon className="size-3.5" />
        {entry.clinicCity ? t("patients.history.clinic", { name: entry.clinicName, city: entry.clinicCity }) : entry.clinicName}
      </div>
      {entry.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{entry.notes}</p>}
    </li>
  );
}
