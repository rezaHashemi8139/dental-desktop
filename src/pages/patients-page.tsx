import { useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "@tanstack/react-router";
import {
  CalendarPlusIcon,
  ChevronRightIcon,
  HandCoinsIcon,
  LoaderCircleIcon,
  SearchIcon,
  UserPlusIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useFormatDate } from "@/i18n/calendar";
import { useLanguage } from "@/i18n/use-language";
import {
  BLOOD_TYPE_SYMBOLS,
  formatFileNumber,
  listPatients,
  useLocalUsers,
  type Patient,
  type PatientPage,
} from "@/lib/patients";
import { useAppointmentsRevision } from "@/lib/appointments";
import { usePageSize } from "@/lib/page-size";
import { useDataRevision } from "@/lib/sync";
import { AppointmentDialog } from "@/components/appointment-dialog";
import { ListPagination } from "@/components/list-pagination";
import { PatientDialog } from "@/components/patient-dialog";
import { defaultDoctor } from "@/components/patient-parts";
import { PaymentDialog } from "@/components/payment-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

/** How long typing must pause before searching. */
const SEARCH_DELAY_MS = 250;

/**
 * The patients table, laid out as a grid with its columns spread over the row: the file
 * number and the name always whole; identification code and mobile number whole while
 * there is room, then cut short with an ellipsis; blood type; shortcuts, the sync state
 * and the chevron.
 */
const COLUMNS = "grid-cols-[max-content_max-content_minmax(0,max-content)_minmax(0,max-content)_max-content_max-content] justify-between";
const ROW = "col-span-full grid grid-cols-subgrid items-center";

/** The columns beside the name stay small, and smaller still in a narrow table, leaving room for the name. */
const COMPACT_PADDING = "px-2 @max-md:px-1.5";
const COMPACT_TEXT = "text-xs @max-md:text-[0.6875rem]";

/** A dialog opened from a row's shortcut, without leaving the list. */
type Shortcut = { kind: "appointment" | "payment"; patient: Patient };

/**
 * /patients: the clinic's patients on this computer, those with an appointment today
 * first, by its time, then the others by name; a page at a time,
 * as a table of file number, name, identification code and mobile number; searched
 * by any of them. A row opens the patient; its shortcuts book an
 * appointment or record a payment right here. Works offline; new ones are
 * synced by Rust.
 */
export function PatientsPage() {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const navigate = useNavigate();
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = usePageSize("patients");
  // The page shown, with its number: `page` moves first, while the next one loads.
  const [list, setList] = useState<(PatientPage & { page: number }) | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [adding, setAdding] = useState(false);
  const [shortcut, setShortcut] = useState<Shortcut | null>(null);
  const session = useSession();
  // The doctors an appointment can be booked with.
  const users = useLocalUsers(can(session, "appointments.create") ? session?.userId : undefined);
  // Read again after each sync: other computers may have added or changed patients.
  const dataRevision = useDataRevision();
  // And after booking an appointment from a row: today's come first.
  const appointmentsRevision = useAppointmentsRevision();
  // And after recording a payment from a row: it may settle a debt.
  const [paymentsRevision, setPaymentsRevision] = useState(0);
  // The query last searched: only typing waits before searching, turning a page does not.
  const searched = useRef(query);

  useEffect(() => {
    let current = true;
    const timer = setTimeout(
      () => {
        searched.current = query;
        listPatients(query, page, pageSize).then(
          (result) => {
            if (!current) return;
            // The list shrank (e.g. after a sync) and this page is past its end: show the last one.
            const lastPage = Math.max(1, Math.ceil(result.total / result.pageSize));
            if (page > lastPage) {
              setPage(lastPage);
              return;
            }
            setList({ ...result, page });
            setError(null);
          },
          (e) => current && setError(toRustMessage(e)),
        );
      },
      query === searched.current ? 0 : SEARCH_DELAY_MS,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [query, page, pageSize, dataRevision, appointmentsRevision, paymentsRevision]);

  return (
    <Card className="w-full max-w-5xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle>{t("patients.title")}</CardTitle>
            <CardDescription>{t("patients.description")}</CardDescription>
          </div>
          {can(session, "patients.create") && (
            <Button onClick={() => setAdding(true)} data-guide={t("guide.patients.add")}>
              <UserPlusIcon data-icon="inline-start" />
              {t("patients.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="relative">
          <SearchIcon className="pointer-events-none absolute inset-s-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="ps-8"
            type="search"
            placeholder={t("patients.search")}
            aria-label={t("patients.search")}
            data-guide={t("guide.patients.search")}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setPage(1);
            }}
            autoFocus
          />
        </div>

        {error ? (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        ) : list === null ? (
          <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
            <LoaderCircleIcon className="size-4 animate-spin" />
            {t("patients.loading")}
          </p>
        ) : list.patients.length === 0 ? (
          <p className="py-2 text-sm text-muted-foreground">{query.trim() ? t("patients.noResults") : t("patients.empty")}</p>
        ) : (
          <>
            {list.similar && <p className="text-sm text-amber-700 dark:text-amber-400">{t("patients.similar")}</p>}
            <div
              className="@container overflow-x-auto rounded-lg border"
              data-guide={t("guide.patients.list")}
              data-guide-title={t("patients.title")}
            >
              {/* Never narrower than the names: a narrower window scrolls the table instead. */}
              <table className={`grid w-full min-w-min text-sm ${COLUMNS}`}>
                <thead className="contents">
                  <tr className={`${ROW} border-b bg-muted/50 text-xs text-muted-foreground`}>
                    <th className={`py-2 ps-3 pe-2 text-start font-normal ${COMPACT_TEXT}`}>{t("patients.fields.fileNumber")}</th>
                    <th className="px-3 py-2 text-start font-normal">{t("patients.columns.name")}</th>
                    <th className={`truncate py-2 text-start font-normal ${COMPACT_PADDING} ${COMPACT_TEXT}`}>{t("patients.fields.identityCode")}</th>
                    <th className={`truncate py-2 text-start font-normal ${COMPACT_PADDING} ${COMPACT_TEXT}`}>{t("patients.columns.mobile")}</th>
                    <th className={`py-2 text-start font-normal ${COMPACT_PADDING} ${COMPACT_TEXT}`}>{t("patients.fields.bloodType")}</th>
                    {/* Sync state and the chevron: no heading. */}
                    <th />
                  </tr>
                </thead>
                <tbody className="contents divide-y">
                  {list.patients.map((patient) => (
                    <tr
                      key={patient.id}
                      // The whole row opens the patient; the name is the link for the keyboard.
                      onClick={() => navigate({ to: "/patients/$patientId", params: { patientId: patient.id } })}
                      className={`${ROW} cursor-pointer transition-colors hover:bg-accent`}
                    >
                      <td className={`py-2.5 ps-3 pe-2 tabular-nums ${COMPACT_TEXT}`}>{formatFileNumber(patient.fileNumber, language.code)}</td>
                      <td className="px-3 py-2.5">
                        {/* In a narrow table the appointment goes under the name, leaving the other columns their room. */}
                        <span className="flex flex-col items-start gap-x-2 gap-y-0.5 @3xl:flex-row @3xl:items-center">
                          <span className="flex items-center gap-2">
                            <Link
                              to="/patients/$patientId"
                              params={{ patientId: patient.id }}
                              className="block rounded-sm text-base font-medium whitespace-nowrap outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
                            >
                              {patient.firstName} {patient.lastName}
                            </Link>
                            {patient.owes && <Badge variant="destructive">{t("patients.owes")}</Badge>}
                          </span>
                          {patient.appointmentAt !== null && (
                            <Badge variant="secondary">
                              {t("appointments.todayAt", { time: formatDate(patient.appointmentAt, { timeStyle: "short" }) })}
                            </Badge>
                          )}
                        </span>
                      </td>
                      <td className={`truncate py-2.5 tabular-nums ${COMPACT_PADDING} ${COMPACT_TEXT}`}>
                        <bdi dir="ltr">{patient.identity}</bdi>
                      </td>
                      <td className={`truncate py-2.5 tabular-nums ${COMPACT_PADDING} ${COMPACT_TEXT}`}>
                        {patient.phone ? <bdi dir="ltr">{patient.phone}</bdi> : <span className="text-muted-foreground">—</span>}
                      </td>
                      <td className={`py-2.5 whitespace-nowrap ${COMPACT_PADDING}`}>
                        {patient.bloodType ? (
                          <bdi dir="ltr">{BLOOD_TYPE_SYMBOLS[patient.bloodType]}</bdi>
                        ) : (
                          <span className="text-muted-foreground">—</span>
                        )}
                      </td>
                      <td className={`py-2.5 ${COMPACT_PADDING}`}>
                        <span className="flex items-center justify-end gap-1.5">
                          {can(session, "finance.record") && (
                            <RowShortcut
                              icon={HandCoinsIcon}
                              label={t("payments.add")}
                              guide={t("guide.patients.payment")}
                              onClick={() => setShortcut({ kind: "payment", patient })}
                            />
                          )}
                          {can(session, "appointments.create") && (
                            <RowShortcut
                              icon={CalendarPlusIcon}
                              label={t("appointments.add")}
                              guide={t("guide.patients.appointment")}
                              onClick={() => setShortcut({ kind: "appointment", patient })}
                            />
                          )}
                          <SyncBadge state={patient.syncState} />
                          <ChevronRightIcon className="size-4 shrink-0 text-muted-foreground rtl:rotate-180" />
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <ListPagination
              page={list.page}
              pageSize={list.pageSize}
              total={list.total}
              shown={list.patients.length}
              onPageChange={setPage}
              onPageSizeChange={setPageSize}
            />
          </>
        )}
      </CardContent>

      <PatientDialog
        open={adding}
        onOpenChange={setAdding}
        onSaved={(saved) => {
          setAdding(false);
          navigate({ to: "/patients/$patientId", params: { patientId: saved.id } });
        }}
      />
      {shortcut?.kind === "payment" && (
        <PaymentDialog
          open
          onOpenChange={(next) => !next && setShortcut(null)}
          patientId={shortcut.patient.id}
          patientName={`${shortcut.patient.firstName} ${shortcut.patient.lastName}`}
          kind="payment"
          onSaved={() => {
            setShortcut(null);
            setPaymentsRevision((revision) => revision + 1);
          }}
        />
      )}
      {session && shortcut?.kind === "appointment" && (
        <AppointmentDialog
          open
          onOpenChange={(next) => !next && setShortcut(null)}
          patientId={shortcut.patient.id}
          patientName={`${shortcut.patient.firstName} ${shortcut.patient.lastName}`}
          users={users}
          defaultDoctor={defaultDoctor(session, users)}
          onSaved={() => setShortcut(null)}
        />
      )}
    </Card>
  );
}

/** A row's shortcut, as an icon with its label on hover. Its click does not reach the row, which opens the patient. */
function RowShortcut({
  icon: Icon,
  label,
  guide,
  onClick,
}: {
  icon: LucideIcon;
  label: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  onClick: () => void;
}) {
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={label}
      title={label}
      data-guide={guide}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
    >
      <Icon />
    </Button>
  );
}
