import { useEffect, useState } from "react";
import { Link } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { useSession } from "@/auth/store";
import { localIsoDate, useCalendar, useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { usePageSize } from "@/lib/page-size";
import { useLocalUsers, type LocalUser } from "@/lib/patients";
import { useTreatmentTypes } from "@/lib/treatment-types";
import { treatmentsReport, type TreatmentsReport } from "@/lib/treatments-report";
import { cn } from "@/lib/utils";
import { calendarMonth, localMidnight, nextDay } from "@/lib/work-hours";
import { DateField } from "@/components/date-field";
import { DiscountedAmount } from "@/components/discounted-amount";
import { ExpensePageHeader, ExpensePageStatus, MoneyTotals, OWED_CLASS, PAID_CLASS } from "@/components/expense-parts";
import { ListPagination } from "@/components/list-pagination";
import { TreatmentName, userNameIn } from "@/components/patient-parts";
import { SelectField } from "@/components/select-field";
import { ToothBadge } from "@/components/tooth-mark";
import { Card, CardContent } from "@/components/ui/card";

/** The value of a filter that does not narrow the report: a list item's value cannot be "". */
const ALL = "all";

interface Filters {
  /** Gregorian "YYYY-MM-DD", as in DateField. */
  from: string | null;
  to: string | null;
  typeId: string;
  doctorId: string;
  page: number;
}

/**
 * /reports/treatments: the treatments performed in a period, of every type or one, by
 * every doctor or one: which patients had them, what they cost, and what was received
 * and is still owed for each. A patient opens their financial record. Read from this computer only.
 */
export function TreatmentsReportPage() {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { calendar } = useCalendar();
  const users = useLocalUsers(useSession()?.userId);
  const types = useTreatmentTypes() ?? [];
  const [filters, setFilters] = useState<Filters>(() => ({
    from: localIsoDate(calendarMonth(Date.now(), calendar).start),
    to: localIsoDate(Date.now()),
    typeId: ALL,
    doctorId: ALL,
    page: 1,
  }));
  const [pageSize, setPageSize] = usePageSize("treatmentsReport");
  const [report, setReport] = useState<TreatmentsReport | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const { from, to, typeId, doctorId, page } = filters;
  const validPeriod = !!from && !!to && from <= to;

  useEffect(() => {
    if (!from || !to || from > to) return;
    let current = true;
    treatmentsReport({
      from: localMidnight(from),
      to: localMidnight(nextDay(to)),
      treatmentTypeId: typeId === ALL ? undefined : typeId,
      performedBy: doctorId === ALL ? undefined : doctorId,
      page,
      pageSize,
    }).then(
      (result) => {
        if (!current) return;
        setReport(result);
        setError(null);
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [from, to, typeId, doctorId, page, pageSize]);

  const filterBy = (change: Partial<Filters>) => setFilters((current) => ({ ...current, page: 1, ...change }));
  const number = (value: number) => value.toLocaleString(language.code);

  return (
    <div data-page-align="top" className="flex w-full max-w-6xl flex-col gap-4">
      <ExpensePageHeader title={t("treatmentsReport.title")} description={t("treatmentsReport.description")} />
      <Card data-guide={t("guide.treatmentsReport.filters")} data-guide-title={t("guide.titles.filters")}>
        <CardContent className="grid gap-4 md:grid-cols-2">
          <DateField id="report-from" label={t("treatmentsReport.from")} value={from} onChange={(value) => filterBy({ from: value })} />
          <DateField
            id="report-to"
            label={t("treatmentsReport.to")}
            error={validPeriod ? null : t("treatmentsReport.invalidPeriod")}
            value={to}
            onChange={(value) => filterBy({ to: value })}
            min={from ?? undefined}
          />
          <SelectField
            id="report-type"
            label={t("treatments.fields.type")}
            placeholder={t("treatmentsReport.allTypes")}
            error={null}
            options={[
              { value: ALL, label: t("treatmentsReport.allTypes") },
              ...types.map((type) => ({
                value: type.id,
                label: type.active ? type.name : t("treatments.typeInactive", { name: type.name }),
              })),
            ]}
            value={typeId}
            onValueChange={(value) => filterBy({ typeId: value })}
          />
          <SelectField
            id="report-doctor"
            label={t("treatments.fields.performedBy")}
            placeholder={t("treatmentsReport.allDoctors")}
            error={null}
            options={[
              { value: ALL, label: t("treatmentsReport.allDoctors") },
              ...users.filter((user) => user.isDoctor).map((user) => ({ value: user.id, label: user.fullName || user.username })),
            ]}
            value={doctorId}
            onValueChange={(value) => filterBy({ doctorId: value })}
          />
        </CardContent>
      </Card>

      {validPeriod &&
        (error || !report ? (
          <ExpensePageStatus error={error} />
        ) : report.treatments === 0 ? (
          <p className="text-sm text-muted-foreground">{t("treatmentsReport.empty")}</p>
        ) : (
          <>
            <p className="text-sm font-medium">
              {t("treatmentsReport.count", { treatments: number(report.treatments), patients: number(report.patients) })}
            </p>
            <MoneyTotals
              guide={t("guide.treatmentsReport.totals")}
              totals={[
                { label: t("treatments.fields.fee"), value: report.totals.fee },
                { label: t("treatments.fields.discount"), value: report.totals.discount },
                { label: t("treatmentsReport.total"), value: report.totals.total },
                { label: t("treatmentsReport.received"), value: report.totals.received, className: PAID_CLASS },
                {
                  label: t("treatmentsReport.remaining"),
                  value: report.totals.remaining,
                  className: report.totals.remaining > 0 ? OWED_CLASS : undefined,
                },
              ]}
            />
            <p className="text-xs text-muted-foreground">{t("treatmentsReport.receivedHint")}</p>
            <ReportTable report={report} users={users} />
            <ListPagination
              page={page}
              pageSize={report.pageSize}
              total={report.treatments}
              shown={report.rows.length}
              onPageChange={(next) => filterBy({ page: next })}
              onPageSizeChange={setPageSize}
            />
          </>
        ))}
    </div>
  );
}

function ReportTable({ report, users }: { report: TreatmentsReport; users: LocalUser[] }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const userName = userNameIn(users);
  return (
    <div
      className="overflow-x-auto rounded-lg border"
      data-guide={t("guide.treatmentsReport.list")}
      data-guide-title={t("treatmentsReport.title")}
    >
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b bg-muted/50 text-xs text-muted-foreground">
            <th className="px-3 py-2 text-start font-normal">{t("treatmentsReport.patient")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("treatments.fields.performedOn")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("treatments.fields.type")}</th>
            <th className="px-3 py-2 text-start font-normal">{t("treatments.fields.performedBy")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("treatments.fields.fee")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("treatmentsReport.received")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("treatmentsReport.remaining")}</th>
          </tr>
        </thead>
        <tbody className="divide-y">
          {report.rows.map((row) => {
            const { fee, discount, total, received, remaining } = row.amounts;
            return (
              <tr key={row.treatmentId}>
                <td className="px-3 py-2.5">
                  <Link
                    to="/patients/$patientId"
                    params={{ patientId: row.patientId }}
                    className="rounded-sm font-medium outline-none hover:underline focus-visible:ring-3 focus-visible:ring-ring/50"
                  >
                    {row.patientName || t("treatments.unknown")}
                  </Link>
                </td>
                <td className="px-3 py-2.5 whitespace-nowrap">{formatDate(row.performedAt, { dateStyle: "medium" })}</td>
                <td className="px-3 py-2.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <TreatmentName treatment={row} />
                    {row.tooth && <ToothBadge code={row.tooth} />}
                  </div>
                </td>
                <td className="px-3 py-2.5">
                  {userName(row.performedBy) ?? t(row.performedBy ? "treatments.performedByUnknown" : "treatments.performedByNone")}
                </td>
                {fee === 0 ? (
                  <td colSpan={3} className="px-3 py-2.5 text-end text-muted-foreground">
                    {t("treatmentsReport.noFee")}
                  </td>
                ) : (
                  <>
                    <td className="px-3 py-2.5 text-end">
                      <DiscountedAmount before={fee} discount={discount} total={total} />
                    </td>
                    <td className="px-3 py-2.5 text-end whitespace-nowrap tabular-nums">{formatMoney(received)}</td>
                    <td className={cn("px-3 py-2.5 text-end whitespace-nowrap tabular-nums", remaining > 0 && OWED_CLASS)}>
                      {formatMoney(remaining)}
                    </td>
                  </>
                )}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
