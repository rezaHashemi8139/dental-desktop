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
  SmartphoneIcon,
  SparklesIcon,
  TruckIcon,
  UsersIcon,
  UsersRoundIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, canAny, useSession } from "@/auth/store";
import { useOnlineColleagues } from "@/lib/lan";
import { useConversations } from "@/lib/lan-chat";
import { DATABASE_PERMISSIONS, EXPENSES_SECTION_PERMISSIONS, WORK_HOURS_PERMISSIONS } from "@/lib/roles";
import { useSidebar } from "@/lib/sidebar";
import { usePhones } from "@/lib/use-phones";
import { UnreadBadge } from "@/components/lan-chat-list";
import { UserMenu } from "@/components/user-menu";
import { Button } from "@/components/ui/button";

type NavItem = {
  isVisible: boolean;
  to: LinkProps["to"];
  /** Active on this page only, not on the pages below it. */
  exact?: boolean;
  icon: LucideIcon;
  label: string;
  /** What the guide says about the page (src/components/guide-button.tsx). */
  guide: string;
  /** Messages the user has not read. */
  unread?: number;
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
 * local network or an earlier conversation, and Phones a phone the user connected before. The logged-in user and their menu stay at the bottom while the list scrolls.
 *
 * While it is not open beside the page (src/lib/sidebar.ts), only its icons take room there: hovering them, or
 * reaching them by keyboard, opens the whole sidebar over the page, whose width stays the same (the `rail` variant,
 * src/index.css).
 */
export function AppSidebar() {
  const { t } = useTranslation();
  const session = useSession();
  const { colleagues } = useOnlineColleagues();
  const { conversations } = useConversations();
  const { phones } = usePhones();
  const { open } = useSidebar();
  const restricted = !!session?.billing;
  const workHours = canAny(session, WORK_HOURS_PERMISSIONS);
  const groups: NavGroup[] = [
    {
      id: "daily",
      items: [
        { isVisible: !restricted, to: "/home", icon: HouseIcon, label: t("nav.home"), guide: t("guide.sections.home") },
        {
          isVisible: can(session, "patients.view"),
          to: "/patients",
          icon: UsersIcon,
          label: t("nav.patients"),
          guide: t("guide.sections.patients"),
        },
        {
          isVisible: can(session, "messages.use") && !!(colleagues?.length || conversations?.length),
          to: "/messages",
          icon: MessagesSquareIcon,
          label: t("nav.messages"),
          guide: t("guide.sections.messages"),
          unread: conversations?.reduce((sum, { unread }) => sum + unread, 0),
        },
        {
          isVisible: can(session, "ai.use"),
          to: "/assistant",
          icon: SparklesIcon,
          label: t("nav.assistant"),
          guide: t("guide.sections.assistant"),
        },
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
          guide: t("guide.sections.reports"),
        },
        {
          isVisible: can(session, "reports.treatments"),
          to: "/reports/treatments",
          icon: ClipboardListIcon,
          label: t("nav.treatmentsReport"),
          guide: t("guide.sections.treatmentsReport"),
        },
        {
          isVisible: canAny(session, EXPENSES_SECTION_PERMISSIONS),
          to: can(session, "expenses.view") ? "/expenses" : "/expenses/colleagues",
          icon: ReceiptIcon,
          label: t("nav.expenses"),
          guide: t("guide.sections.expenses"),
        },
        {
          isVisible: can(session, "suppliers.view"),
          to: "/suppliers",
          icon: TruckIcon,
          label: t("nav.suppliers"),
          guide: t("guide.sections.suppliers"),
        },
      ],
    },
    {
      id: "colleagues",
      label: t("nav.groups.colleagues"),
      items: [
        {
          isVisible: workHours,
          to: "/work-hours",
          exact: true,
          icon: ClockIcon,
          label: t("nav.workHours"),
          guide: t("guide.sections.workHours"),
        },
        {
          isVisible: workHours,
          to: "/work-hours/report",
          icon: FileChartColumnIcon,
          label: t("nav.workHoursReport"),
          guide: t("guide.sections.workHoursReport"),
        },
        {
          isVisible: can(session, "employees.view"),
          to: "/employees",
          icon: UsersRoundIcon,
          label: t("nav.employees"),
          guide: t("guide.sections.employees"),
        },
        {
          isVisible: can(session, "employees.roles"),
          to: "/roles",
          icon: ShieldCheckIcon,
          label: t("nav.roles"),
          guide: t("guide.sections.roles"),
        },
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
          guide: t("guide.sections.database"),
        },
        {
          isVisible: !!phones?.length,
          to: "/phones",
          icon: SmartphoneIcon,
          label: t("nav.phones"),
          guide: t("guide.sections.phones"),
        },
        {
          isVisible: !!session?.isOwner,
          to: "/subscription",
          icon: CreditCardIcon,
          label: t("nav.subscription"),
          guide: t("guide.sections.subscription"),
        },
      ],
    },
  ];
  const shownGroups = groups
    .map((group) => ({ ...group, items: group.items.filter((item) => item.isVisible) }))
    .filter((group) => group.items.length > 0);

  return (
    <aside data-sidebar={open ? "open" : "rail"} className="relative z-10 w-60 shrink-0 data-[sidebar=rail]:w-14.5">
      <div className="absolute inset-y-0 start-0 w-60 overflow-hidden bg-background transition-[width] duration-200 in-data-[sidebar=rail]:shadow-lg motion-reduce:transition-none rail:w-14.5 rail:shadow-none">
        {/* Takes its new width at once, so nothing in it wraps or moves while the edge slides. */}
        <div className="flex h-full w-60 flex-col border-e bg-muted/40 rail:w-14.5">
          <nav
            aria-label={t("nav.label")}
            className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto px-3 pt-3 pb-1 rail:[&::-webkit-scrollbar]:hidden"
          >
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
        </div>
      </div>
    </aside>
  );
}

/** A group named by its small label, which ends in a decorative line; a screen reader announces it on entering. */
function LabelledNavGroup({ label, items }: { label: string; items: NavItem[] }) {
  const labelId = useId();
  return (
    <div role="group" aria-labelledby={labelId} className="flex shrink-0 flex-col gap-0.5">
      <div className="flex min-h-4.5 cursor-default items-center gap-2 ps-2 pe-1 text-[11px]/[18px] font-medium text-muted-foreground select-none after:h-px after:flex-[1_0_16px] after:bg-border">
        <span id={labelId} className="min-w-0 wrap-anywhere rail:hidden">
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
        <SidebarLink
          key={String(item.to)}
          to={item.to}
          exact={item.exact}
          icon={item.icon}
          label={item.label}
          guide={item.guide}
          unread={item.unread}
        />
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

function SidebarLink({ to, exact, icon: Icon, label, guide, unread = 0 }: Omit<NavItem, "isVisible">) {
  return (
    <Button asChild variant="ghost" className={`relative w-full justify-start ${ACTIVE_ITEM_CLASSES}`}>
      <Link to={to} activeOptions={{ exact }} data-guide={guide} data-guide-title={label}>
        <Icon data-icon="inline-start" />
        <span className="truncate rail:opacity-0">{label}</span>
        <UnreadBadge count={unread} className="ms-auto rail:hidden" />
        {unread > 0 && <span aria-hidden className="absolute start-6 top-1 hidden size-2 rounded-full bg-destructive rail:block" />}
      </Link>
    </Button>
  );
}
