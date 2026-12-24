import { useId } from "react";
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
  SparklesIcon,
  TruckIcon,
  UsersIcon,
  UsersRoundIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, canAny, useSession } from "@/auth/store";
import { useOnlineColleagues } from "@/lib/lan";
import { DATABASE_PERMISSIONS, EXPENSES_SECTION_PERMISSIONS, WORK_HOURS_PERMISSIONS } from "@/lib/roles";
import { UserMenu } from "@/components/user-menu";
import { Button } from "@/components/ui/button";

type NavItem = {
  isVisible: boolean;
  to: LinkProps["to"];
  /** Active on this page only, not on the pages below it. */
  exact?: boolean;
  icon: LucideIcon;
  label: string;
};

type NavGroup = {
  /** Stable React key: labels come from downloadable language files and may repeat. */
  id: "daily" | "finance" | "colleagues" | "system";
  /** Shown above the group, unless it is the first group shown. */
  label?: string;
  items: NavItem[];
};

/**
 * Side navigation of the logged-in pages (src/router.tsx), grouped by job: daily work, finance, colleagues, system.
 * Link marks the current page with data-status="active" (a link also stays active on the pages below it, unless
 * `exact`). Each page shows only if the user's role opens it (the router checks the same); a group with no page
 * shown is left out. Every group but the first one shown starts with its small label and line. The clinic owner
 * also has the subscription page; a restricted login has nothing else. Messages also needs a colleague online on the
 * local network. The logged-in user and their menu stay at the bottom while the list scrolls.
 */
export function AppSidebar() {
  const { t } = useTranslation();
  const session = useSession();
  const { colleagues } = useOnlineColleagues();
  const restricted = !!session?.billing;
  const workHours = canAny(session, WORK_HOURS_PERMISSIONS);
  const groups: NavGroup[] = [
    {
      id: "daily",
      items: [
        { isVisible: !restricted, to: "/home", icon: HouseIcon, label: t("nav.home") },
        { isVisible: can(session, "patients.view"), to: "/patients", icon: UsersIcon, label: t("nav.patients") },
        {
          isVisible: can(session, "messages.use") && !!colleagues?.length,
          to: "/messages",
          icon: MessagesSquareIcon,
          label: t("nav.messages"),
        },
        { isVisible: can(session, "ai.use"), to: "/assistant", icon: SparklesIcon, label: t("nav.assistant") },
      ],
    },
    {
      id: "finance",
      label: t("nav.groups.finance"),
      items: [
        {
          isVisible: can(session, "reports.view"),
          to: "/reports",
          exact: true,
          icon: ChartNoAxesCombinedIcon,
          label: t("nav.reports"),
        },
        {
          isVisible: can(session, "reports.treatments"),
          to: "/reports/treatments",
          icon: ClipboardListIcon,
          label: t("nav.treatmentsReport"),
        },
        {
          isVisible: canAny(session, EXPENSES_SECTION_PERMISSIONS),
          to: can(session, "expenses.view") ? "/expenses" : "/expenses/colleagues",
          icon: ReceiptIcon,
          label: t("nav.expenses"),
        },
        { isVisible: can(session, "suppliers.view"), to: "/suppliers", icon: TruckIcon, label: t("nav.suppliers") },
      ],
    },
    {
      id: "colleagues",
      label: t("nav.groups.colleagues"),
      items: [
        { isVisible: workHours, to: "/work-hours", exact: true, icon: ClockIcon, label: t("nav.workHours") },
        {
          isVisible: workHours,
          to: "/work-hours/report",
          icon: FileChartColumnIcon,
          label: t("nav.workHoursReport"),
        },
        {
          isVisible: can(session, "employees.view"),
          to: "/employees",
          icon: UsersRoundIcon,
          label: t("nav.employees"),
        },
        { isVisible: can(session, "employees.roles"), to: "/roles", icon: ShieldCheckIcon, label: t("nav.roles") },
      ],
    },
    {
      id: "system",
      label: t("nav.groups.system"),
      items: [
        {
          isVisible: canAny(session, DATABASE_PERMISSIONS),
          to: "/database",
          icon: DatabaseIcon,
          label: t("nav.database"),
        },
        { isVisible: !!session?.isOwner, to: "/subscription", icon: CreditCardIcon, label: t("nav.subscription") },
      ],
    },
  ];
  const shownGroups = groups
    .map((group) => ({ ...group, items: group.items.filter((item) => item.isVisible) }))
    .filter((group) => group.items.length > 0);

  return (
    <aside className="flex w-60 shrink-0 flex-col border-e bg-muted/40">
      <nav aria-label={t("nav.label")} className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-3 pt-3 pb-1">
        {shownGroups.map((group, index) =>
          index > 0 && group.label ? (
            <LabelledNavGroup key={group.id} label={group.label} items={group.items} />
          ) : (
            <NavItems key={group.id} items={group.items} />
          ),
        )}
      </nav>
      {session && (
        <div className="mx-3 shrink-0 border-t py-3">
          <UserMenu session={session} />
        </div>
      )}
    </aside>
  );
}

/** A group named by its small label, which ends in a decorative line; a screen reader announces it on entering. */
function LabelledNavGroup({ label, items }: { label: string; items: NavItem[] }) {
  const labelId = useId();
  return (
    <div role="group" aria-labelledby={labelId} className="flex shrink-0 flex-col gap-0.5">
      <div className="flex min-h-[18px] cursor-default items-center gap-2 ps-2 pe-1 text-[11px]/[18px] font-medium text-muted-foreground select-none after:h-px after:flex-[1_0_16px] after:bg-border">
        <span id={labelId} className="min-w-0 [overflow-wrap:anywhere]">
          {label}
        </span>
      </div>
      <NavItems items={items} />
    </div>
  );
}

function NavItems({ items }: { items: NavItem[] }) {
  return (
    <div className="flex shrink-0 flex-col gap-1">
      {items.map((item) => (
        <SidebarLink key={String(item.to)} to={item.to} exact={item.exact} icon={item.icon} label={item.label} />
      ))}
    </div>
  );
}

/**
 * The current page's item: the logo's deep blue with white text. Its hover keeps the fill (the ghost variant's dark
 * hover would replace it), and its focus ring stands off the fill by a gap in the page background, because the
 * default ring hardly shows against the blue.
 */
const ACTIVE_ITEM_CLASSES = [
  "data-[status=active]:bg-brand-end data-[status=active]:text-primary-foreground",
  "dark:data-[status=active]:hover:bg-brand-end",
  "data-[status=active]:focus-visible:border-transparent data-[status=active]:focus-visible:ring-2",
  "data-[status=active]:focus-visible:ring-ring data-[status=active]:focus-visible:ring-offset-2",
  "data-[status=active]:focus-visible:ring-offset-background",
].join(" ");

function SidebarLink({ to, exact, icon: Icon, label }: Omit<NavItem, "isVisible">) {
  return (
    <Button asChild variant="ghost" className={`w-full justify-start ${ACTIVE_ITEM_CLASSES}`}>
      <Link to={to} activeOptions={{ exact }}>
        <Icon data-icon="inline-start" />
        {label}
      </Link>
    </Button>
  );
}
