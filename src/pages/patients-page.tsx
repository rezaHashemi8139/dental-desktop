import { useEffect, useRef, useState } from "react";
import { Link, useNavigate } from "@tanstack/react-router";
import { ChevronRightIcon, LoaderCircleIcon, SearchIcon, UserPlusIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { BLOOD_TYPE_SYMBOLS, listPatients, PATIENT_PAGE_SIZE, type PatientPage } from "@/lib/patients";
import { useSyncStatus } from "@/lib/sync";
import { ListPagination } from "@/components/list-pagination";
import { PatientDialog } from "@/components/patient-dialog";
import { SyncBadge } from "@/components/sync-badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";

/** How long typing must pause before searching. */
const SEARCH_DELAY_MS = 250;

/**
 * /patients: the clinic's patients on this computer, by name and a page at a time,
 * as a table of name, identification code and mobile number; searched by any of
 * them. A row opens the patient. Works offline; new ones are
 * synced by Rust.
 */
export function PatientsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [query, setQuery] = useState("");
  const [page, setPage] = useState(1);
  // The page shown, with its number: `page` moves first, while the next one loads.
  const [list, setList] = useState<(PatientPage & { page: number }) | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [adding, setAdding] = useState(false);
  const session = useSession();
  // Read again after each sync: other computers may have added or changed patients.
  const { lastSyncedAt } = useSyncStatus();
  // The query last searched: only typing waits before searching, turning a page does not.
  const searched = useRef(query);

  useEffect(() => {
    let current = true;
    const timer = setTimeout(
      () => {
        searched.current = query;
        listPatients(query, page).then(
          (result) => {
            if (!current) return;
            // The list shrank (e.g. after a sync) and this page is past its end: show the last one.
            const lastPage = Math.max(1, Math.ceil(result.total / PATIENT_PAGE_SIZE));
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
  }, [query, page, lastSyncedAt]);

  return (
    <Card className="w-full max-w-5xl">
      <CardHeader>
        <div className="flex flex-wrap items-start gap-3">
          <div className="flex min-w-0 flex-1 flex-col gap-1.5">
            <CardTitle>{t("patients.title")}</CardTitle>
            <CardDescription>{t("patients.description")}</CardDescription>
          </div>
          {can(session, "patients.create") && (
            <Button onClick={() => setAdding(true)}>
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
            <div className="overflow-x-auto rounded-lg border">
              <table className="w-full text-sm">
                <thead>
                  <tr className="border-b bg-muted/50 text-xs text-muted-foreground">
                    <th className="px-3 py-2 text-start font-normal">{t("patients.columns.name")}</th>
                    <th className="px-3 py-2 text-start font-normal">{t("patients.fields.identityCode")}</th>
                    <th className="px-3 py-2 text-start font-normal">{t("patients.columns.mobile")}</th>
                    <th className="px-3 py-2 text-start font-normal">{t("patients.fields.bloodType")}</th>
                    {/* Sync state and the chevron: no heading. */}
                    <th className="w-0" />
                  </tr>
                </thead>
                <tbody className="divide-y">
                  {list.patients.map((patient) => (
                    <tr
                      key={patient.id}
                      // The whole row opens the patient; the name is the link for the keyboard.
                      onClick={() => navigate({ to: "/patients/$patientId", params: { patientId: patient.id } })}
                      className="cursor-pointer transition-colors hover:bg-accent"
                    >
                      <td className="max-w-0 px-3 py-2.5">
                        <Link
                          to="/patients/$patientId"
                          params={{ patientId: patient.id }}
                          className="block truncate rounded-sm text-base font-medium outline-none focus-visible:ring-3 focus-visible:ring-ring/50"
                        >
                          {patient.firstName} {patient.lastName}
                        </Link>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">
                        <bdi dir="ltr">{patient.identity}</bdi>
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap tabular-nums">
                        {patient.phone ? <bdi dir="ltr">{patient.phone}</bdi> : <span className="text-muted-foreground">—</span>}
                      </td>
                      <td className="px-3 py-2.5 whitespace-nowrap">
                        {patient.bloodType ? (
                          <bdi dir="ltr">{BLOOD_TYPE_SYMBOLS[patient.bloodType]}</bdi>
                        ) : (
                          <span className="text-muted-foreground">—</span>
                        )}
                      </td>
                      <td className="px-3 py-2.5">
                        <span className="flex items-center justify-end gap-2">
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
              pageSize={PATIENT_PAGE_SIZE}
              total={list.total}
              shown={list.patients.length}
              onPageChange={setPage}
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
    </Card>
  );
}
