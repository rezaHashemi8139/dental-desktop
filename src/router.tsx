import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  redirect,
} from "@tanstack/react-router";
import { checkConnectivity } from "@/auth/connectivity";
import { connectionStatus, type ConnectionMode } from "@/auth/session";
import { canAny, getSession } from "@/auth/store";
import {
  COLLEAGUE_PAYMENTS_PERMISSIONS,
  DATABASE_PERMISSIONS,
  EXPENSES_SECTION_PERMISSIONS,
  WORK_HOURS_PERMISSIONS,
  type Permission,
} from "@/lib/roles";
import { ExpensesSection } from "@/components/expense-parts";
import { RootLayout } from "@/pages/root-layout";
import { AppLayout } from "@/pages/app-layout";
import { AssistantPage } from "@/pages/assistant-page";
import { AuthLayout, CheckingConnection, LoginPage, RegisterPage } from "@/pages/auth-layout";
import { CloseVisitPage, type CloseVisitSearch } from "@/pages/close-visit-page";
import { ColleaguePaymentsPage } from "@/pages/colleague-payments-page";
import { DatabasePage } from "@/pages/database-page";
import { EmployeesPage } from "@/pages/employees-page";
import { ExpensesPage } from "@/pages/expenses-page";
import { HomePage } from "@/pages/home-page";
import { InvoicePage } from "@/pages/invoice-page";
import { InvoicesPage } from "@/pages/invoices-page";
import { MessagesPage } from "@/pages/messages-page";
import { PatientFinancePage } from "@/pages/patient-finance-page";
import { PatientPage } from "@/pages/patient-page";
import { PatientTreatmentsPage } from "@/pages/patient-treatments-page";
import { PatientsPage } from "@/pages/patients-page";
import { ReportsPage } from "@/pages/reports-page";
import { RolesPage } from "@/pages/roles-page";
import { RunningCostsPage } from "@/pages/running-costs-page";
import { SubscriptionPage } from "@/pages/subscription-page";
import { SuppliersPage } from "@/pages/suppliers-page";
import { TreatmentsReportPage } from "@/pages/treatments-report-page";
import { WorkHoursPage } from "@/pages/work-hours-page";
import { WorkHoursReportPage } from "@/pages/work-hours-report-page";

/**
 * Pages. A desktop app has no address bar, so history lives in memory.
 *
 * /            → /home or /login
 * /login       ┐ "auth" layout: only when logged out; checks the server first,
 * /register    ┘ then follows connectivity changes by itself
 * /home        ┐ "app" layout (sidebar): only when logged in; pages read the session with useSession().
 *              │ Every page below /home needs a permission of the user's role (src/lib/roles.ts)
 * /patients    │ the clinic's patients, searched by name or code
 * /patients/$patientId │ one patient: details, alerts, recording treatments and payments
 * /patients/$patientId/treatments │ their treatment record: this clinic's and other clinics'
 * /patients/$patientId/finance │ their financial record (this computer only): debts, payments, refunds
 * /patients/$patientId/close-visit │ closing a visit in one save: treatments, payment, next appointment, done mark
 * /work-hours  │ recording hours worked (local only), and adding a user to the clinic
 * /work-hours/report │ hours worked per month, of one user or everyone, with each day's details
 * /messages   │ colleagues online on the clinic's local network
 * /assistant  │ «دندان هوشمند»: the colleague's own conversations with the AI assistant, and its action log
 * /reports     │ the financial summary (this computer only): income, expenses, profit, activity, by month or year
 * /reports/treatments │ the treatments of a period (this computer only): patients, fees and what was received
 * /expenses    │ the clinic's expenses (this computer only): what was paid in a month, and what is owed
 * /expenses/running │ running costs: rent, bills, general purchases, repairs and services
 * /expenses/invoices │ suppliers' invoices: medical supplies and work done outside, such as by labs
 * /expenses/invoices/$invoiceId │ one invoice: items, payments, history
 * /expenses/colleagues │ payments to colleagues: salaries, advances, bonuses, doctors' shares
 * /suppliers   │ suppliers and collaborators, shared with other clinics (never anything financial)
 * /database    │ backups and clearing the clinic database
 * /employees   │ everyone who works or worked at the clinic: employment status, history, ending and restarting
 * /roles       │ roles, their permissions, and who has which
 * /subscription┘ the owner's subscription; the only page of a restricted (billing-only) login
 *
 * Pages read their route's data with getRouteApi("<route id>") instead of importing this file.
 */

const rootRoute = createRootRoute({ component: RootLayout });

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  beforeLoad: () => {
    throw redirect({ to: getSession() ? "/home" : "/login" });
  },
});

// --- Logged out -------------------------------------------------------------

const authRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: "auth",
  beforeLoad: () => {
    if (getSession()) throw redirect({ to: "/home" });
  },
  // Which login screen to show. Checked on every visit to the login screen
  // (startup, after logout) and on "retry", not when switching login ↔ register.
  // The check goes through the connectivity store, so the header indicator shows it.
  // A new object every run, so the layout notices even an unchanged mode (see useLiveMode).
  loader: (): Promise<{ mode: ConnectionMode }> =>
    checkConnectivity()
      .then(() => connectionStatus(false))
      .catch((): ConnectionMode => "unavailable")
      .then((mode) => ({ mode })),
  staleTime: Infinity,
  gcTime: 0,
  pendingMs: 200,
  pendingComponent: CheckingConnection,
  component: AuthLayout,
});

const loginRoute = createRoute({
  getParentRoute: () => authRoute,
  path: "login",
  // ?registered=<username> after a successful sign-up.
  validateSearch: (search: Record<string, unknown>): { registered?: string } =>
    typeof search.registered === "string" ? { registered: search.registered } : {},
  component: LoginPage,
});

const registerRoute = createRoute({
  getParentRoute: () => authRoute,
  path: "register",
  component: RegisterPage,
});

// --- Logged in --------------------------------------------------------------

/** A guard that leaves for /home unless the user's role has one of `permissions`. */
function isIsoDay(value: unknown): value is string {
  return typeof value === "string" && /^\d{4}-\d{2}-\d{2}$/.test(value);
}

function requireAny(...permissions: Permission[]) {
  return () => {
    if (!canAny(getSession(), permissions)) throw redirect({ to: "/home" });
  };
}

const appRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: "app",
  beforeLoad: ({ location }) => {
    const session = getSession();
    if (!session) throw redirect({ to: "/login" });
    // The owner's restricted login (no subscription in force): nothing else works.
    if (session.billing && location.pathname !== "/subscription") throw redirect({ to: "/subscription" });
  },
  component: AppLayout,
});

const homeRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "home",
  // ?trialPlan=<name>&trialEndsAt=<unix seconds> right after a first clinic started a free trial;
  // ?day=<YYYY-MM-DD> back from closing a visit of that day.
  validateSearch: (search: Record<string, unknown>): { trialPlan?: string; trialEndsAt?: number; day?: string } => ({
    ...(typeof search.trialPlan === "string" && typeof search.trialEndsAt === "number"
      ? { trialPlan: search.trialPlan, trialEndsAt: search.trialEndsAt }
      : {}),
    ...(isIsoDay(search.day) ? { day: search.day } : {}),
  }),
  component: HomePage,
});

const patientsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "patients",
  beforeLoad: requireAny("patients.view"),
  component: PatientsPage,
});

const patientRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "patients/$patientId",
  beforeLoad: requireAny("patients.view"),
  component: PatientPage,
});

const patientTreatmentsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "patients/$patientId/treatments",
  beforeLoad: requireAny("treatments.view"),
  component: PatientTreatmentsPage,
});

const patientFinanceRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "patients/$patientId/finance",
  beforeLoad: requireAny("finance.view"),
  component: PatientFinancePage,
});

// Closing a visit: for roles that record any of its parts, and see patients.
const closeVisitRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "patients/$patientId/close-visit",
  // ?appointment=<id> the row's appointment; from=home|patient where to go back; day=<YYYY-MM-DD> the home day.
  validateSearch: (search: Record<string, unknown>): CloseVisitSearch => ({
    from: search.from === "home" ? "home" : "patient",
    ...(typeof search.appointment === "string" ? { appointment: search.appointment } : {}),
    ...(isIsoDay(search.day) ? { day: search.day } : {}),
  }),
  beforeLoad: () => {
    requireAny("patients.view")();
    requireAny("treatments.create", "finance.record", "appointments.create")();
  },
  component: CloseVisitPage,
});

// Working hours: for roles that record or see them.
const workHoursSectionRoute = createRoute({
  getParentRoute: () => appRoute,
  id: "work-hours-section",
  beforeLoad: requireAny(...WORK_HOURS_PERMISSIONS),
});

const workHoursRoute = createRoute({
  getParentRoute: () => workHoursSectionRoute,
  path: "work-hours",
  component: WorkHoursPage,
});

const workHoursReportRoute = createRoute({
  getParentRoute: () => workHoursSectionRoute,
  path: "work-hours/report",
  component: WorkHoursReportPage,
});

const messagesRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "messages",
  beforeLoad: requireAny("messages.use"),
  component: MessagesPage,
});

const assistantRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "assistant",
  beforeLoad: requireAny("ai.use"),
  component: AssistantPage,
});

const reportsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "reports",
  beforeLoad: requireAny("reports.view"),
  component: ReportsPage,
});

const treatmentsReportRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "reports/treatments",
  beforeLoad: requireAny("reports.treatments"),
  component: TreatmentsReportPage,
});

// The expenses pages share their tabs (ExpensesSection), for roles that see expenses or payments to colleagues.
const expensesSectionRoute = createRoute({
  getParentRoute: () => appRoute,
  id: "expenses-section",
  beforeLoad: requireAny(...EXPENSES_SECTION_PERMISSIONS),
  component: ExpensesSection,
});

const expensesRoute = createRoute({
  getParentRoute: () => expensesSectionRoute,
  path: "expenses",
  beforeLoad: requireAny("expenses.view"),
  component: ExpensesPage,
});

const runningCostsRoute = createRoute({
  getParentRoute: () => expensesSectionRoute,
  path: "expenses/running",
  beforeLoad: requireAny("expenses.view"),
  component: RunningCostsPage,
});

const invoicesRoute = createRoute({
  getParentRoute: () => expensesSectionRoute,
  path: "expenses/invoices",
  beforeLoad: requireAny("expenses.view"),
  component: InvoicesPage,
});

const invoiceRoute = createRoute({
  getParentRoute: () => expensesSectionRoute,
  path: "expenses/invoices/$invoiceId",
  beforeLoad: requireAny("expenses.view"),
  component: InvoicePage,
});

const colleaguePaymentsRoute = createRoute({
  getParentRoute: () => expensesSectionRoute,
  path: "expenses/colleagues",
  beforeLoad: requireAny(...COLLEAGUE_PAYMENTS_PERMISSIONS),
  component: ColleaguePaymentsPage,
});

const suppliersRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "suppliers",
  beforeLoad: requireAny("suppliers.view"),
  component: SuppliersPage,
});

const databaseRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "database",
  beforeLoad: requireAny(...DATABASE_PERMISSIONS),
  component: DatabasePage,
});

const employeesRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "employees",
  beforeLoad: requireAny("employees.view"),
  component: EmployeesPage,
});

const rolesRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "roles",
  beforeLoad: requireAny("employees.roles"),
  component: RolesPage,
});

const subscriptionRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "subscription",
  component: SubscriptionPage,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  authRoute.addChildren([loginRoute, registerRoute]),
  appRoute.addChildren([
    homeRoute,
    patientsRoute,
    patientRoute,
    patientTreatmentsRoute,
    patientFinanceRoute,
    closeVisitRoute,
    workHoursSectionRoute.addChildren([workHoursRoute, workHoursReportRoute]),
    messagesRoute,
    assistantRoute,
    reportsRoute,
    treatmentsReportRoute,
    expensesSectionRoute.addChildren([
      expensesRoute,
      runningCostsRoute,
      invoicesRoute,
      invoiceRoute,
      colleaguePaymentsRoute,
    ]),
    suppliersRoute,
    databaseRoute,
    employeesRoute,
    rolesRoute,
    subscriptionRoute,
  ]),
]);

export const router = createRouter({
  routeTree,
  history: createMemoryHistory({ initialEntries: ["/"] }),
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
