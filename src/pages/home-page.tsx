import { useMemo } from "react";
import { getRouteApi } from "@tanstack/react-router";
import {
  BadgeCheckIcon,
  CalendarClockIcon,
  CloudIcon,
  CloudOffIcon,
  GiftIcon,
  StethoscopeIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useDemo } from "@/auth/demo";
import { can, useSession } from "@/auth/store";
import { atLocalTime, useFormatDate } from "@/i18n/calendar";
import { useAppointments } from "@/lib/appointments";
import { useLocalUsers, type LocalUser } from "@/lib/patients";
import { nextIsoDay } from "@/lib/reminders";
import { AppointmentList } from "@/components/appointment-list";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { ClockCard, HomeMonthEvents, useHomeCalendar } from "@/components/home-clock";
import { SystemClockWarning } from "@/components/system-clock-warning";

const homeRoute = getRouteApi("/app/home");

/**
 * The clinic's appointments of the day picked on the home calendar (today unless another is picked),
 * as a section of the user card.
 */
function HomeAppointments({ day, today, users }: { day: string; today: string; users: LocalUser[] }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const range = useMemo(() => ({ from: atLocalTime(day, "00:00"), to: atLocalTime(nextIsoDay(day), "00:00") }), [day]);
  const appointments = useAppointments(range);
  return (
    <div
      className="flex flex-col gap-(--card-spacing)"
      data-guide={t("guide.home.appointments")}
      data-guide-title={t("appointments.title")}
    >
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <CalendarClockIcon className="size-5 text-muted-foreground" />
          {day === today
            ? t("appointments.today")
            : t("appointments.onDay", { date: formatDate(range.from, { dateStyle: "full" }) })}
        </CardTitle>
        <CardDescription>{t("appointments.homeDescription")}</CardDescription>
      </CardHeader>
      <CardContent>
        {appointments?.length ? (
          <AppointmentList appointments={appointments} users={users} view="day" />
        ) : (
          <p className="text-sm text-muted-foreground">{t("appointments.emptyDay")}</p>
        )}
      </CardContent>
    </div>
  );
}

export function HomePage() {
  const { t } = useTranslation();
  // Live: an offline session that reconnects shows as online right away.
  const session = useSession();
  // Right after a first clinic started a free trial (src/pages/auth-layout.tsx).
  const { trialPlan, trialEndsAt, day } = homeRoute.useSearch();
  const formatDate = useFormatDate();
  const demo = useDemo();
  const home = useHomeCalendar(day);
  const users = useLocalUsers(session?.userId);
  const isDoctor = users.some((user) => user.id === session?.userId && user.isDoctor);
  // The app layout leaves for /login when there is no session.
  if (!session) return null;

  // In the language and calendar chosen in Settings.
  const offlineUntil = formatDate(session.offlineUntil * 1000, { dateStyle: "medium", timeStyle: "short" });
  const roleKey = `roles.${session.role}`;
  const role = (t as unknown as (key: string, options: object) => string)(roleKey, { defaultValue: session.role });

  return (
    <div className="flex w-full max-w-4xl flex-col gap-4">
      <SystemClockWarning />
      <div className="grid items-start gap-4 lg:grid-cols-2">
        {/* The calendar first (the start side); one card beside it: the user, then the day's appointments. */}
        <ClockCard home={home} />
        <Card size="sm" className="w-full">
          <CardHeader data-guide={t("guide.home.account")} data-guide-title={t("account.menu.label")}>
            <CardTitle className="flex flex-wrap items-center gap-2">
              {session.isAdmin && (
                <BadgeCheckIcon className="size-5 fill-sky-500 text-white" aria-label={t("home.admin")}>
                  <title>{t("home.admin")}</title>
                </BadgeCheckIcon>
              )}
              {session.fullName || session.username}
              <Badge variant="secondary">{role}</Badge>
              {isDoctor && (
                <Badge variant="outline">
                  <StethoscopeIcon />
                  {t("members.doctor.label")}
                </Badge>
              )}
            </CardTitle>
          </CardHeader>
          <CardContent className="flex flex-col gap-3 text-sm">
            {trialPlan && trialEndsAt && (
              <Alert variant="info">
                <GiftIcon />
                <AlertTitle>{t("home.trial.title")}</AlertTitle>
                <AlertDescription>
                  {t("home.trial.description", { plan: trialPlan, date: formatDate(trialEndsAt * 1000) })}
                </AlertDescription>
              </Alert>
            )}
            {!demo.active && (
              <div className="flex items-center gap-2">
                {session.online ? (
                  <Badge>
                    <CloudIcon />
                    {t("home.online")}
                  </Badge>
                ) : (
                  <Badge variant="destructive">
                    <CloudOffIcon />
                    {t("home.offline")}
                  </Badge>
                )}
                <span className="text-muted-foreground">{t("home.offlineUntil", { date: offlineUntil })}</span>
              </div>
            )}
          </CardContent>
          {can(session, "appointments.view") && (
            <>
              <div className="border-t" />
              <HomeAppointments day={home.picked.day ?? home.today} today={home.today} users={users} />
            </>
          )}
        </Card>
      </div>
      {/* The month's occasions and birthdays: across the whole page, under both cards. */}
      <HomeMonthEvents home={home} />
    </div>
  );
}
