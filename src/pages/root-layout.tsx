import { useEffect, type ReactNode } from "react";
import { Outlet } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { useDemo } from "@/auth/demo";
import { useSession } from "@/auth/store";
import { useCurrency } from "@/i18n/currency";
import { setAssistantCurrency } from "@/lib/assistant";
import { BirthdayConfetti } from "@/components/birthday-confetti";
import { ConnectivityIndicator } from "@/components/connectivity-indicator";
import { DemoDialog } from "@/components/demo-dialog";
import { DemoIndicator } from "@/components/demo-indicator";
import { GuideButton } from "@/components/guide-button";
import { HeaderClock } from "@/components/header-clock";
import { LanConflictIndicator } from "@/components/lan-conflict-indicator";
import { LanShareOffer } from "@/components/lan-share-offer";
import { LanguageSwitcher } from "@/components/language-switcher";
import { LoginLockoutScreen } from "@/components/login-lockout-screen";
import { PhoneIndicator } from "@/components/phone-indicator";
import { ReminderToast } from "@/components/reminder-toast";
import { SettingsDialog } from "@/components/settings-dialog";
import { SyncIndicator } from "@/components/sync-indicator";
import { SidebarSwitcher } from "@/components/sidebar-switcher";
import { ThemeSwitcher } from "@/components/theme-switcher";
import { TodayIndicators } from "@/components/today-indicators";
import { UpdateButton } from "@/components/update-button";
import { UpdateRequiredScreen } from "@/components/update-required-screen";
import { useLoginLockoutEnd } from "@/lib/login-lockout";
import { useUpdate } from "@/lib/update";

/**
 * Header around every page; the pages fill the rest of the window. While this
 * version must be updated (a forced update), the update screen replaces every page.
 * While logging in is locked after too many wrong passwords, only the time left is
 * shown, in place of everything.
 */
export function RootLayout() {
  const { t } = useTranslation();
  const { status: update } = useUpdate();
  const session = useSession();
  const demo = useDemo();
  const lockoutEnd = useLoginLockoutEnd();
  const loggedIn = !!session && !session.locked;
  const { currency } = useCurrency();
  // Here rather than on the assistant's page: the phone uses the assistant while another page is open.
  useEffect(() => {
    void setAssistantCurrency(currency.id);
  }, [currency.id]);
  if (lockoutEnd !== null) return <LoginLockoutScreen endsAt={lockoutEnd} />;
  return (
    <div className="flex h-svh flex-col">
      <header className="flex items-center justify-between gap-4 border-b px-4 py-2">
        <div className="flex items-center gap-2">
          {loggedIn && !update.required && <SidebarSwitcher />}
          <img src="/logo.svg" alt="" className="size-6" />
          <h1 className="text-sm font-semibold">{t("app.title")}</h1>
        </div>
        <div className="flex items-center gap-2">
          <TodayIndicators />
          <HeaderClock />
          {!demo.active && <UpdateButton />}
          <PhoneIndicator />
          {demo.active ? (
            <DemoIndicator />
          ) : (
            <>
              {!update.required && <LanConflictIndicator />}
              <SyncIndicator />
              <ConnectivityIndicator />
            </>
          )}
          {!session && demo.available && !demo.active && !update.required && <DemoDialog />}
          {/* Only while logged in (not on the login or lock screen). */}
          {loggedIn && !session.billing && !update.required && <GuideButton />}
          {loggedIn && <ThemeSwitcher />}
          {loggedIn && !update.required && <SettingsDialog />}
          {/* On the login screens, the language alone; once logged in it is in Settings. */}
          {!session && <LanguageSwitcher />}
        </div>
      </header>

      {/* Layouts fill it: a centered PageArea, plus the sidebar once logged in. */}
      <main className="flex min-h-0 flex-1">
        {update.required ? (
          <PageArea>
            <UpdateRequiredScreen />
          </PageArea>
        ) : (
          <Outlet />
        )}
      </main>
      <BirthdayConfetti />
      <ReminderToast />
      {!demo.active && !update.required && <LanShareOffer />}
    </div>
  );
}

/**
 * Scrolls by itself and centers its content while it fits; taller content starts
 * at the top instead of being cut off.
 */
export function PageArea({ children }: { children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-1 overflow-y-auto p-6">
      {/* Centered, unless the page asks to stay at the top (data-page-align="top") or to be exactly
          as high as this area and scroll inside itself ("fill"). */}
      <div className="m-auto flex w-full justify-center has-data-[page-align=fill]:my-0 has-data-[page-align=top]:mt-0">{children}</div>
    </div>
  );
}
