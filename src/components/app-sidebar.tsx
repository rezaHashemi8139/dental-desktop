import { Link, type LinkProps } from "@tanstack/react-router";
import {
  ChartNoAxesCombinedIcon,
  ClipboardListIcon,
  ClockIcon,
  CreditCardIcon,
  DatabaseIcon,
  FileChartColumnIcon,
  HouseIcon,
  MessagesSquareIcon,
  ReceiptIcon,
  ShieldCheckIcon,
  TruckIcon,
  UsersIcon,
  UsersRoundIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, canAny, useSession } from "@/auth/store";
import { DATABASE_PERMISSIONS, EXPENSES_SECTION_PERMISSIONS, WORK_HOURS_PERMISSIONS } from "@/lib/roles";
import { UserMenu } from "@/components/user-menu";
import { Button } from "@/components/ui/button";

/**
 * Side navigation of the logged-in pages (src/router.tsx). Link marks the
 * current page with data-status="active" (a link also stays active on the pages
 * below it, unless `exact`). Each page shows only if the user's role opens it (the
 * router checks the same). The clinic owner also has the subscription page; a restricted login has nothing else. The logged-in user
 * and their menu are at the bottom.
 */
export function AppSidebar() {
  const { t } = useTranslation();
  const session = useSession();
  const restricted = !!session?.billing;
  const workHours = canAny(session, WORK_HOURS_PERMISSIONS);
  return (
    <aside className="flex w-60 shrink-0 flex-col overflow-y-auto border-e bg-muted/40 p-3">
      <nav aria-label={t("nav.label")} className="flex flex-col gap-1">
        {!restricted && <SidebarLink to="/home" icon={HouseIcon} label={t("nav.home")} />}
        {can(session, "patients.view") && <SidebarLink to="/patients" icon={UsersIcon} label={t("nav.patients")} />}
        {workHours && <SidebarLink to="/work-hours" exact icon={ClockIcon} label={t("nav.workHours")} />}
        {workHours && (
          <SidebarLink to="/work-hours/report" icon={FileChartColumnIcon} label={t("nav.workHoursReport")} />
        )}
        {can(session, "messages.use") && (
          <SidebarLink to="/messages" icon={MessagesSquareIcon} label={t("nav.messages")} />
        )}
        {can(session, "reports.view") && (
          <SidebarLink to="/reports" exact icon={ChartNoAxesCombinedIcon} label={t("nav.reports")} />
        )}
        {can(session, "reports.treatments") && (
          <SidebarLink to="/reports/treatments" icon={ClipboardListIcon} label={t("nav.treatmentsReport")} />
        )}
        {canAny(session, EXPENSES_SECTION_PERMISSIONS) && (
          <SidebarLink
            to={can(session, "expenses.view") ? "/expenses" : "/expenses/colleagues"}
            icon={ReceiptIcon}
            label={t("nav.expenses")}
          />
        )}
        {can(session, "suppliers.view") && <SidebarLink to="/suppliers" icon={TruckIcon} label={t("nav.suppliers")} />}
        {can(session, "employees.view") && (
          <SidebarLink to="/employees" icon={UsersRoundIcon} label={t("nav.employees")} />
        )}
        {can(session, "employees.roles") && <SidebarLink to="/roles" icon={ShieldCheckIcon} label={t("nav.roles")} />}
        {canAny(session, DATABASE_PERMISSIONS) && (
          <SidebarLink to="/database" icon={DatabaseIcon} label={t("nav.database")} />
        )}
        {session?.isOwner && <SidebarLink to="/subscription" icon={CreditCardIcon} label={t("nav.subscription")} />}
      </nav>
      {session && (
        <div className="mt-auto border-t pt-3">
          <UserMenu session={session} />
        </div>
      )}
    </aside>
  );
}

function SidebarLink({
  to,
  exact,
  icon: Icon,
  label,
}: {
  to: LinkProps["to"];
  /** Active on this page only, not on the pages below it. */
  exact?: boolean;
  icon: LucideIcon;
  label: string;
}) {
  return (
    <Button
      asChild
      variant="ghost"
      className="w-full justify-start data-[status=active]:bg-accent data-[status=active]:text-accent-foreground"
    >
      <Link to={to} activeOptions={{ exact }}>
        <Icon data-icon="inline-start" />
        {label}
      </Link>
    </Button>
  );
}
