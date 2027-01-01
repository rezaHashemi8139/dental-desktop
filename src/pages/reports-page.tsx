import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ActivityIcon,
  CalendarCheckIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  ClipboardListIcon,
  CreditCardIcon,
  HandCoinsIcon,
  PiggyBankIcon,
  ReceiptIcon,
  ScaleIcon,
  StethoscopeIcon,
  TrendingDownIcon,
  TrendingUpIcon,
  UserPlusIcon,
  WalletIcon,
  type LucideIcon,
} from "lucide-react";
import { Area, AreaChart, Bar, BarChart, CartesianGrid, XAxis, YAxis } from "recharts";
import { useTranslation } from "react-i18next";
import { useCalendar, useFormatDate } from "@/i18n/calendar";
import { fromStored, useCurrency, useFormatMoney } from "@/i18n/currency";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import {
  financialReport,
  income,
  profit,
  reportRange,
  type FinancialReport,
  type ReportPeriod,
  type ReportRange,
} from "@/lib/reports";
import { cn } from "@/lib/utils";
import { ExpensePageHeader, ExpensePageStatus, OWED_CLASS, PAID_CLASS } from "@/components/expense-parts";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import {
  ChartContainer,
  ChartLegend,
  ChartLegendContent,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from "@/components/ui/chart";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";

const PERIODS: ReportPeriod[] = ["month", "year"];

/**
 * Series colors, light and dark: categorical slots validated together for color
 * vision deficiencies (blue and orange; aqua and violet).
 */
const SERIES_COLORS = {
  income: { light: "#257de0", dark: "#338ced" },
  expenses: { light: "#f47230", dark: "#e76624" },
  treatments: { light: "#00b894", dark: "#00a888" },
  appointments: { light: "#6a4ce2", dark: "#9887ef" },
} as const;

/** Bars never grow thicker than this (px), however few the days or months. */
const MAX_BAR_SIZE = 24;
const BAR_RADIUS: [number, number, number, number] = [4, 4, 0, 0];
const CHART_CLASS = "aspect-auto h-64 w-full";
/** Room (px) for compact ticks such as "۱۲۰ میلیون". */
const Y_AXIS_WIDTH = 64;

/**
 * /reports: the clinic's financial summary for its owner, over a month or a year:
 * income, expenses, profit and what patients owe, how busy the clinic was, each
 * compared with the period before and charted by day or month. Read from this computer only.
 */
export function ReportsPage() {
  const { t } = useTranslation();
  const { calendar } = useCalendar();
  const [period, setPeriod] = useState<ReportPeriod>("month");
  // Any moment in the period shown: the period itself follows the calendar.
  const [anchor, setAnchor] = useState(() => Date.now());
  const [report, setReport] = useState<FinancialReport | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const range = useMemo(() => reportRange(period, anchor, calendar), [period, anchor, calendar]);

  useEffect(() => {
    let current = true;
    financialReport(range).then(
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
  }, [range]);

  return (
    <div data-page-align="top" className="flex w-full max-w-6xl flex-col gap-4">
      <ExpensePageHeader
        title={t("reports.title")}
        description={t("reports.description")}
        actions={
          <div className="flex flex-wrap gap-2" data-guide={t("guide.reports.period")} data-guide-title={t("guide.titles.period")}>
            <Tabs value={period} onValueChange={(value) => setPeriod(value as ReportPeriod)}>
              <TabsList>
                {PERIODS.map((value) => (
                  <TabsTrigger key={value} value={value}>
                    {t(`reports.periods.${value}`)}
                  </TabsTrigger>
                ))}
              </TabsList>
            </Tabs>
            <PeriodNav period={period} range={range} onChange={setAnchor} />
          </div>
        }
      />
      {error || !report ? (
        <ExpensePageStatus error={error} />
      ) : (
        <>
          <MoneyStats report={report} period={period} />
          <ActivityStats report={report} period={period} />
          <CashFlowChart report={report} period={period} range={range} />
          <ActivityChart report={report} period={period} range={range} />
          <div className="grid gap-4 md:grid-cols-2">
            <ProceduresCard report={report} />
            <MethodsCard report={report} />
          </div>
        </>
      )}
    </div>
  );
}

/** The month or year shown, with buttons for the one before and after (not past the current one). */
function PeriodNav({ period, range, onChange }: { period: ReportPeriod; range: ReportRange; onChange: (anchor: number) => void }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const start = range.edges[0];
  const end = range.edges[range.edges.length - 1];
  return (
    <div className="flex items-center">
      <Button variant="ghost" size="icon-sm" aria-label={t(`reports.previous.${period}`)} onClick={() => onChange(start - 1)}>
        <ChevronRightIcon className="ltr:rotate-180" />
      </Button>
      <span className="min-w-28 text-center text-sm font-medium">
        {formatDate(start, period === "month" ? { year: "numeric", month: "long" } : { year: "numeric" })}
      </span>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t(`reports.next.${period}`)}
        disabled={end > Date.now()}
        onClick={() => onChange(end)}
      >
        <ChevronLeftIcon className="ltr:rotate-180" />
      </Button>
    </div>
  );
}

/** How much `current` changed since `previous`, as a fraction; null when there is nothing to compare with. */
function change(current: number, previous: number): number | null {
  return previous === 0 ? null : (current - previous) / Math.abs(previous);
}

interface Stat {
  icon: LucideIcon;
  label: string;
  value: string;
  valueClassName?: string;
  /** Since the period before (see `change`). */
  change?: number | null;
  /** Whether a rise is good news (income) or bad (expenses). */
  riseIsGood?: boolean;
  hint?: string;
}

function StatGrid({
  title,
  guide,
  stats,
  period,
}: {
  title: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  stats: Stat[];
  period: ReportPeriod;
}) {
  return (
    <div className="grid grid-cols-2 gap-4 lg:grid-cols-4" data-guide={guide} data-guide-title={title}>
      {stats.map((stat) => (
        <StatCard key={stat.label} stat={stat} period={period} />
      ))}
    </div>
  );
}

function StatCard({ stat, period }: { stat: Stat; period: ReportPeriod }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const percent = new Intl.NumberFormat(language.code, { style: "percent", maximumFractionDigits: 0 });
  const Icon = stat.icon;
  const rising = (stat.change ?? 0) > 0;
  const TrendIcon = rising ? TrendingUpIcon : TrendingDownIcon;
  return (
    <Card size="sm">
      <CardContent className="flex flex-col gap-2">
        <div className="flex items-center gap-2 text-muted-foreground">
          <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
            <Icon className="size-4" />
          </span>
          <span className="min-w-0 truncate text-xs">{stat.label}</span>
        </div>
        <span className={cn("truncate text-lg font-semibold tabular-nums", stat.valueClassName)}>{stat.value}</span>
        {stat.change != null && stat.change !== 0 ? (
          <span className="flex items-center gap-1 text-xs text-muted-foreground">
            <span
              className={cn(
                "flex items-center gap-0.5 font-medium tabular-nums",
                rising === (stat.riseIsGood ?? true) ? PAID_CLASS : OWED_CLASS,
              )}
            >
              <TrendIcon className="size-3.5" />
              {percent.format(Math.abs(stat.change))}
            </span>
            <span className="truncate">{t(`reports.comparedTo.${period}`)}</span>
          </span>
        ) : (
          stat.hint && <span className="truncate text-xs text-muted-foreground">{stat.hint}</span>
        )}
      </CardContent>
    </Card>
  );
}

/** Income, expenses, profit and what patients owe. */
function MoneyStats({ report, period }: { report: FinancialReport; period: ReportPeriod }) {
  const { t } = useTranslation();
  const formatMoney = useFormatMoney();
  const { totals, previous } = report;
  const net = profit(totals);
  return (
    <StatGrid
      title={t("reports.title")}
      guide={t("guide.reports.money")}
      period={period}
      stats={[
        {
          icon: WalletIcon,
          label: t("reports.income"),
          value: formatMoney(income(totals)),
          change: change(income(totals), income(previous)),
          hint: t("reports.incomeHint"),
        },
        {
          icon: ReceiptIcon,
          label: t("reports.expenses"),
          value: formatMoney(totals.expenses),
          change: change(totals.expenses, previous.expenses),
          riseIsGood: false,
        },
        {
          icon: PiggyBankIcon,
          label: t("reports.profit"),
          value: formatMoney(net),
          valueClassName: net < 0 ? OWED_CLASS : undefined,
          change: change(net, profit(previous)),
        },
        {
          icon: ScaleIcon,
          label: t("reports.receivable"),
          value: formatMoney(report.receivable),
          valueClassName: report.receivable > 0 ? OWED_CLASS : undefined,
          hint: t("reports.receivableHint"),
        },
      ]}
    />
  );
}

/** Treatments, appointments, new patients and the fees of the treatments. */
function ActivityStats({ report, period }: { report: FinancialReport; period: ReportPeriod }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  const number = (value: number) => value.toLocaleString(language.code);
  const { totals, previous } = report;
  return (
    <StatGrid
      title={t("guide.titles.activity")}
      guide={t("guide.reports.activity")}
      period={period}
      stats={[
        {
          icon: StethoscopeIcon,
          label: t("reports.treatments"),
          value: number(totals.treatments),
          change: change(totals.treatments, previous.treatments),
        },
        {
          icon: CalendarCheckIcon,
          label: t("reports.appointments"),
          value: number(totals.appointments),
          change: change(totals.appointments, previous.appointments),
        },
        {
          icon: UserPlusIcon,
          label: t("reports.newPatients"),
          value: number(totals.newPatients),
          change: change(totals.newPatients, previous.newPatients),
        },
        {
          icon: HandCoinsIcon,
          label: t("reports.billed"),
          value: formatMoney(totals.billed),
          change: change(totals.billed, previous.billed),
          hint: t("reports.billedHint"),
        },
      ]}
    />
  );
}

/** What each chart point is named by: a short name on the axis, a full one in the tooltip. */
function useBucketLabels(period: ReportPeriod, range: ReportRange) {
  const formatDate = useFormatDate();
  return range.edges.slice(0, -1).map((start) =>
    period === "month"
      ? { label: formatDate(start, { day: "numeric" }), title: formatDate(start, { dateStyle: "medium" }) }
      : { label: formatDate(start, { month: "short" }), title: formatDate(start, { year: "numeric", month: "long" }) },
  );
}

/** Axis and tooltip settings shared by the charts, following the language's direction. */
function useChartAxes(config: ChartConfig, format: (value: number) => string) {
  const { language } = useLanguage();
  const rtl = language.dir === "rtl";
  const tooltip = (
    <ChartTooltip
      content={
        <ChartTooltipContent
          labelFormatter={(_, payload) => payload[0]?.payload.title}
          formatter={(value, name, item) => (
            <>
              <span className="size-2.5 shrink-0 rounded-xs" style={{ background: item.color }} />
              <span className="flex flex-1 items-center justify-between gap-4 leading-none">
                <span className="text-muted-foreground">{config[String(name)]?.label}</span>
                <span className="font-medium text-foreground tabular-nums">{format(Number(value))}</span>
              </span>
            </>
          )}
        />
      }
    />
  );
  return {
    grid: <CartesianGrid vertical={false} />,
    xAxis: <XAxis dataKey="label" reversed={rtl} tickLine={false} axisLine={false} tickMargin={8} minTickGap={8} />,
    yAxisProps: { orientation: rtl ? "right" : "left", textAnchor: "end", tickLine: false, axisLine: false, width: Y_AXIS_WIDTH } as const,
    tooltip,
    legend: <ChartLegend content={<ChartLegendContent />} />,
  };
}

/** Income and expenses by day or month. */
function CashFlowChart({ report, period, range }: { report: FinancialReport; period: ReportPeriod; range: ReportRange }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { currency } = useCurrency();
  const formatMoney = useFormatMoney();
  const labels = useBucketLabels(period, range);
  const config = {
    income: { label: t("reports.income"), theme: SERIES_COLORS.income },
    expenses: { label: t("reports.expenses"), theme: SERIES_COLORS.expenses },
  } satisfies ChartConfig;
  const { grid, xAxis, yAxisProps, tooltip, legend } = useChartAxes(config, formatMoney);
  const compact = new Intl.NumberFormat(language.code, { notation: "compact", maximumFractionDigits: 1 });
  const data = report.buckets.map((bucket, index) => ({ ...labels[index], income: income(bucket), expenses: bucket.expenses }));
  return (
    <ChartCard icon={WalletIcon} title={t("reports.cashFlow")} guide={t("guide.reports.cashFlow")} period={period}>
      <ChartContainer config={config} className={CHART_CLASS}>
        <BarChart data={data} barGap={2}>
          {grid}
          {xAxis}
          <YAxis {...yAxisProps} tickFormatter={(value: number) => compact.format(fromStored(value, currency))} />
          {tooltip}
          {legend}
          <Bar dataKey="income" fill="var(--color-income)" radius={BAR_RADIUS} maxBarSize={MAX_BAR_SIZE} />
          <Bar dataKey="expenses" fill="var(--color-expenses)" radius={BAR_RADIUS} maxBarSize={MAX_BAR_SIZE} />
        </BarChart>
      </ChartContainer>
    </ChartCard>
  );
}

/** Treatments and appointments by day or month. */
function ActivityChart({ report, period, range }: { report: FinancialReport; period: ReportPeriod; range: ReportRange }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const labels = useBucketLabels(period, range);
  const number = (value: number) => value.toLocaleString(language.code);
  const config = {
    treatments: { label: t("reports.treatments"), theme: SERIES_COLORS.treatments },
    appointments: { label: t("reports.appointments"), theme: SERIES_COLORS.appointments },
  } satisfies ChartConfig;
  const { grid, xAxis, yAxisProps, tooltip, legend } = useChartAxes(config, number);
  const data = report.buckets.map((bucket, index) => ({
    ...labels[index],
    treatments: bucket.treatments,
    appointments: bucket.appointments,
  }));
  const series = (key: keyof typeof config) => (
    <Area
      dataKey={key}
      type="monotone"
      stroke={`var(--color-${key})`}
      strokeWidth={2}
      fill={`var(--color-${key})`}
      fillOpacity={0.1}
      activeDot={{ r: 4, strokeWidth: 2, stroke: "var(--background)" }}
    />
  );
  return (
    <ChartCard icon={ActivityIcon} title={t("reports.activity")} guide={t("guide.reports.activityChart")} period={period}>
      <ChartContainer config={config} className={CHART_CLASS}>
        <AreaChart data={data}>
          {grid}
          {xAxis}
          <YAxis {...yAxisProps} allowDecimals={false} tickFormatter={number} />
          {tooltip}
          {legend}
          {series("treatments")}
          {series("appointments")}
        </AreaChart>
      </ChartContainer>
    </ChartCard>
  );
}

function ChartCard({
  icon: Icon,
  title,
  guide,
  period,
  children,
}: {
  icon: LucideIcon;
  title: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  period: ReportPeriod;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <Card data-guide={guide} data-guide-title={title}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Icon className="size-4 text-muted-foreground" />
          {title}
        </CardTitle>
        <CardDescription>{t(`reports.split.${period}`)}</CardDescription>
      </CardHeader>
      <CardContent>{children}</CardContent>
    </Card>
  );
}

interface Ranked {
  key: string;
  label: string;
  value: number;
  /** The value as shown at the end of its bar. */
  valueText: string;
  detail?: string;
}

/** Rows with a bar each, as long as its share of the largest value. */
function RankedBars({ rows }: { rows: Ranked[] }) {
  const largest = Math.max(...rows.map((row) => row.value));
  return (
    <ul className="flex flex-col gap-3">
      {rows.map((row) => (
        <li key={row.key} className="flex flex-col gap-1.5 text-sm">
          <div className="flex items-baseline gap-3">
            <span className="min-w-0 flex-1 truncate">{row.label}</span>
            {row.detail && <span className="text-xs text-muted-foreground tabular-nums">{row.detail}</span>}
            <span className="font-semibold tabular-nums">{row.valueText}</span>
          </div>
          <div className="h-1.5 overflow-hidden rounded-full bg-muted">
            <div className="h-full rounded-full bg-primary" style={{ width: `${largest > 0 ? (row.value / largest) * 100 : 0}%` }} />
          </div>
        </li>
      ))}
    </ul>
  );
}

function ListCard({
  icon: Icon,
  title,
  guide,
  description,
  children,
}: {
  icon: LucideIcon;
  title: string;
  /** What the page's guide says about it (src/components/guide-button.tsx). */
  guide: string;
  description: string;
  children: ReactNode;
}) {
  return (
    <Card data-guide={guide} data-guide-title={title}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <Icon className="size-4 text-muted-foreground" />
          {title}
        </CardTitle>
        <CardDescription>{description}</CardDescription>
      </CardHeader>
      <CardContent>{children}</CardContent>
    </Card>
  );
}

/** The most performed procedures, with the fees set for them. */
function ProceduresCard({ report }: { report: FinancialReport }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  return (
    <ListCard
      icon={ClipboardListIcon}
      title={t("reports.procedures.title")}
      guide={t("guide.reports.procedures")}
      description={t("reports.procedures.description")}
    >
      {report.procedures.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t("reports.procedures.none")}</p>
      ) : (
        <RankedBars
          rows={report.procedures.map((procedure) => ({
            key: procedure.procedure,
            label: procedure.procedure,
            value: procedure.count,
            valueText: procedure.count.toLocaleString(language.code),
            detail: procedure.billed > 0 ? formatMoney(procedure.billed) : undefined,
          }))}
        />
      )}
    </ListCard>
  );
}

/** What patients paid, by payment method. */
function MethodsCard({ report }: { report: FinancialReport }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  const percent = new Intl.NumberFormat(language.code, { style: "percent", maximumFractionDigits: 0 });
  const received = report.totals.received;
  return (
    <ListCard
      icon={CreditCardIcon}
      title={t("reports.methods.title")}
      guide={t("guide.reports.methods")}
      description={t("reports.methods.description")}
    >
      {report.methods.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t("reports.methods.none")}</p>
      ) : (
        <RankedBars
          rows={report.methods.map((method) => ({
            key: method.method,
            label: t(`payments.methods.${method.method}`),
            value: method.total,
            valueText: formatMoney(method.total),
            detail: received > 0 ? percent.format(method.total / received) : undefined,
          }))}
        />
      )}
    </ListCard>
  );
}
