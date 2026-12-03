import { useEffect, useMemo, useState } from "react";
import { getRouteApi } from "@tanstack/react-router";
import {
  BadgeCheckIcon,
  CalendarClockIcon,
  CloudIcon,
  CloudOffIcon,
  GiftIcon,
  LoaderCircleIcon,
  LogOutIcon,
  StethoscopeIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useSession } from "@/auth/store";
import { useLogout } from "@/auth/use-logout";
import { atLocalTime, useFormatDate } from "@/i18n/calendar";
import { useAppointments } from "@/lib/appointments";
import { listLocalUsers, type LocalUser } from "@/lib/patients";
import { nextIsoDay } from "@/lib/reminders";
import { AppointmentList } from "@/components/appointment-list";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "@/components/ui/card";
import { ClockCard, HomeMonthEvents, SystemClockWarning, useHomeCalendar } from "@/components/home-clock";

const homeRoute = getRouteApi("/app/home");

/** This computer's copy of the staff, read again when the user `userId` changes. */
function useLocalUsers(userId: string | undefined): LocalUser[] {
  const [users, setUsers] = useState<LocalUser[]>([]);
  useEffect(() => {
    if (!userId) return;
    let current = true;
    listLocalUsers().then(
      (users) => current && setUsers(users),
      (e) => console.warn("Could not list the users:", e),
    );
    return () => {
      current = false;
    };
  }, [userId]);
  return users;
}

/** The clinic's appointments of the day picked on the home calendar (today unless another is picked). */
function HomeAppointments({ day, today, users }: { day: string; today: string; users: LocalUser[] }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const range = useMemo(() => ({ from: atLocalTime(day, "00:00"), to: atLocalTime(nextIsoDay(day), "00:00") }), [day]);
  const appointments = useAppointments(range);
  return (
    <Card className="w-full">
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
    </Card>
  );
}

export function HomePage() {
  const { t } = useTranslation();
  // Live: an offline session that reconnects shows as online right away.
  const session = useSession();
  // Right after a first clinic started a free trial (src/pages/auth-layout.tsx).
  const { trialPlan, trialEndsAt } = homeRoute.useSearch();
  const formatDate = useFormatDate();
  const { logOut, busy } = useLogout();
  const home = useHomeCalendar();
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
        {/* The calendar first (the start side), the welcome card beside it. */}
        <ClockCard home={home} />
        <Card className="w-full">
          <CardHeader>
            <CardTitle>{t("home.welcome", { name: session.fullName || session.username })}</CardTitle>
            <CardDescription>
              <span dir="ltr">{session.username}</span>
            </CardDescription>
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
            <div className="flex items-center gap-2">
              <span className="text-muted-foreground">{t("home.role")}:</span>
              <Badge variant="secondary">{role}</Badge>
              {session.isAdmin && (
                <BadgeCheckIcon className="size-5 fill-sky-500 text-white" aria-label={t("home.admin")}>
                  <title>{t("home.admin")}</title>
                </BadgeCheckIcon>
              )}
              {isDoctor && (
                <Badge variant="outline">
                  <StethoscopeIcon />
                  {t("members.doctor.label")}
                </Badge>
              )}
            </div>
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
          </CardContent>
          <CardFooter>
            <Button variant="outline" onClick={logOut} disabled={busy}>
              {busy ? <LoaderCircleIcon className="animate-spin" /> : <LogOutIcon data-icon="inline-start" />}
              {t("home.logout")}
            </Button>
          </CardFooter>
        </Card>
      </div>
      <HomeAppointments day={home.picked.day ?? home.today} today={home.today} users={users} />
      {/* The month's occasions and birthdays: across the whole page, under both cards. */}
      <HomeMonthEvents home={home} />
    </div>
  );
}
