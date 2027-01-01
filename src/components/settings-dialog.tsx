import { useState, type MouseEvent, type ReactNode } from "react";
import { MonitorOffIcon, SettingsIcon } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTranslation } from "react-i18next";
// Kept up to date by `pnpm build` (scripts/build.mjs), together with tauri.conf.json and Cargo.toml.
import { version } from "../../package.json";
import { useConnectivity } from "@/auth/connectivity";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanEnabled } from "@/lib/lan";
import { useWebsiteListing } from "@/lib/website-listing";
import { useFont } from "@/theme/font";
import { CalendarSwitcher } from "@/components/calendar-switcher";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { CurrencySwitcher } from "@/components/currency-switcher";
import { DeactivateInstallationDialog } from "@/components/deactivate-installation-dialog";
import { FontSwitcher } from "@/components/font-switcher";
import { DialogGuideButton, GUIDED_DIALOG_PROPS } from "@/components/guide-button";
import { LanguageSwitcher } from "@/components/language-switcher";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";

const CREATOR_NAME = "Reza Hashemi";
const CREATOR_URL = "https://www.linkedin.com/in/reza-hashemi-487b2566/";

/** Opens a link in the system browser; a plain target="_blank" would open another app window. */
function openInBrowser(event: MouseEvent<HTMLAnchorElement>) {
  event.preventDefault();
  const url = event.currentTarget.href;
  // Outside Tauri (plain browser) the plugin is missing: fall back to a new tab.
  openUrl(url).catch(() => window.open(url, "_blank", "noopener,noreferrer"));
}

/**
 * Header gear button and the dialog with every setting except the theme, which
 * stays in the header. Shown only while logged in (src/pages/root-layout.tsx).
 * Roles that may change the clinic's settings choose the currency here. Colleagues
 * are managed on the employees page (src/pages/employees-page.tsx).
 */
export function SettingsDialog() {
  const { t } = useTranslation();
  const session = useSession();
  // Only languages written in a script with several fonts (Persian, Iranian Azerbaijani, Luri...) offer a choice.
  const { fonts } = useFont();

  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button
          variant="outline"
          size="icon-sm"
          aria-label={t("settings.label")}
          title={t("settings.label")}
          data-guide={t("guide.settings")}
        >
          <SettingsIcon />
        </Button>
      </DialogTrigger>
      {/* No description: the title says it all. */}
      <DialogContent
        aria-describedby={undefined}
        className="max-h-[calc(100svh-2rem)] overflow-y-auto"
        {...GUIDED_DIALOG_PROPS}
      >
        <DialogHeader>
          <DialogTitle>{t("settings.title")}</DialogTitle>
        </DialogHeader>
        <DialogGuideButton />

        <SettingsSection title={t("settings.region")}>
          <SettingsRow label={t("language.label")} guide={t("guide.settingsRows.language")}>
            <LanguageSwitcher />
          </SettingsRow>
          <SettingsRow label={t("calendar.label")} guide={t("guide.settingsRows.calendar")}>
            <CalendarSwitcher />
          </SettingsRow>
          {can(session, "settings.clinic") && (
            <SettingsRow label={t("currency.label")} guide={t("guide.settingsRows.currency")}>
              <CurrencySwitcher />
            </SettingsRow>
          )}
        </SettingsSection>

        {fonts.length > 1 && (
          <SettingsSection title={t("settings.appearance")}>
            <SettingsRow label={t("font.label")} guide={t("guide.settingsRows.font")}>
              <FontSwitcher />
            </SettingsRow>
          </SettingsSection>
        )}

        <LanSection />

        <WebsiteSection />

        <DeviceSection />

        <section className="flex flex-col gap-1 border-t pt-3 text-xs text-muted-foreground">
          <h3 className="font-medium">{t("settings.about.title")}</h3>
          <p>
            <bdi className="font-medium text-foreground">{t("app.title")}</bdi>{" "}
            {t("settings.about.version", { version })}
          </p>
          <p>{t("settings.about.description")}</p>
          <p>
            {t("settings.about.createdBy")}:{" "}
            <bdi>
              <a
                href={CREATOR_URL}
                target="_blank"
                rel="noopener noreferrer"
                onClick={openInBrowser}
                className="underline underline-offset-3 hover:text-foreground"
              >
                {CREATOR_NAME}
              </a>
            </bdi>
          </p>
        </section>
      </DialogContent>
    </Dialog>
  );
}

/**
 * Deactivating this computer: shown to roles that may change the clinic's settings
 * while the clinic is open, usable
 * only by the clinic owner while the server answers (checked again in
 * src-tauri/src/lib.rs). Otherwise the reason replaces the hint. Ownership is only
 * known online.
 */
function DeviceSection() {
  const { t } = useTranslation();
  const session = useSession();
  const serverReachable = useConnectivity().status.state === "online";
  const [open, setOpen] = useState(false);
  if (!session || !can(session, "settings.clinic") || session.locked || session.billing) return null;

  const blocked = !serverReachable || !session.online
    ? t("database.deactivate.errors.needsServer")
    : !session.isOwner
      ? t("database.deactivate.errors.notOwner")
      : null;

  return (
    <SettingsSection title={t("settings.device.title")}>
      <SettingsRow
        label={t("database.deactivate.title")}
        hint={blocked ?? t("database.deactivate.summary")}
        guide={t("guide.settingsRows.device")}
      >
        <Button variant="destructive" size="sm" disabled={blocked !== null} onClick={() => setOpen(true)}>
          <MonitorOffIcon data-icon="inline-start" />
          {t("database.deactivate.open")}
        </Button>
      </SettingsRow>
      <DeactivateInstallationDialog open={open} onOpenChange={setOpen} username={session.username} />
    </SettingsSection>
  );
}

/**
 * Messaging on the local network for the logged-in colleague: shown to roles that may
 * use messages and change the clinic's settings (checked again in src-tauri/src/lan_setting.rs).
 */
function LanSection() {
  const { t } = useTranslation();
  const session = useSession();
  const shown =
    can(session, "messages.use") && can(session, "settings.clinic") && !session?.locked && !session?.billing;
  const { enabled, error, change } = useLanEnabled(shown);
  if (!shown) return null;

  return (
    <SettingsSection title={t("settings.lan.title")}>
      <SettingsRow
        label={t("settings.lan.enabled")}
        hint={error ? translateMessage(error) : t("settings.lan.hint")}
        guide={t("guide.settingsRows.lan")}
      >
        <Switch
          aria-label={t("settings.lan.enabled")}
          checked={enabled ?? false}
          disabled={enabled === null}
          onCheckedChange={change}
        />
      </SettingsRow>
    </SettingsSection>
  );
}

/**
 * The owner's consent to show the clinic on the public website, asked for with what becomes public;
 * withdrawing it asks nothing. Also in a restricted login, so that it can be withdrawn without a
 * subscription. Checked again in src-tauri/src/lib.rs.
 */
function WebsiteSection() {
  const { t } = useTranslation();
  const session = useSession();
  const serverReachable = useConnectivity().status.state === "online";
  const shown = !!session?.isOwner && !session.locked && (!!session.billing || can(session, "settings.clinic"));
  const usable = shown && serverReachable && session.online;
  const { listed, error: readError, change } = useWebsiteListing(usable);
  const [asking, setAsking] = useState(false);
  const [turnOffError, setTurnOffError] = useState<RustMessage | null>(null);
  if (!shown) return null;

  const error = turnOffError ?? readError;
  const hint = !usable
    ? t("settings.website.errors.needsServer")
    : error
      ? translateMessage(error)
      : t(listed ? "settings.website.onHint" : "settings.website.offHint");

  function toggle(next: boolean) {
    setTurnOffError(null);
    if (next) setAsking(true);
    else change(false).catch((e) => setTurnOffError(toRustMessage(e)));
  }

  return (
    <SettingsSection title={t("settings.website.title")}>
      <SettingsRow label={t("settings.website.listed")} hint={hint} guide={t("guide.settingsRows.website")}>
        <Switch
          aria-label={t("settings.website.listed")}
          checked={listed ?? false}
          disabled={!usable || listed === null}
          onCheckedChange={toggle}
        />
      </SettingsRow>
      <ConfirmDialog
        request={
          asking
            ? {
                title: t("settings.website.consent.title"),
                description: (
                  <>
                    {t("settings.website.consent.public")}
                    <span className="mt-2 block">{t("settings.website.consent.withdraw")}</span>
                  </>
                ),
                confirm: t("settings.website.consent.agree"),
                harmless: true,
                action: () => change(true),
              }
            : null
        }
        onClose={() => setAsking(false)}
        onDone={() => setAsking(false)}
      />
    </SettingsSection>
  );
}

function SettingsSection({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex flex-col">
      <h3 className="text-xs font-medium text-muted-foreground">{title}</h3>
      <div className="divide-y">{children}</div>
    </section>
  );
}

type SettingsRowProps = {
  label: string;
  hint?: string;
  /** What the dialog's guide says about the setting (src/components/guide-button.tsx). */
  guide: string;
  children: ReactNode;
};

function SettingsRow({ label, hint, guide, children }: SettingsRowProps) {
  return (
    <div className="flex items-center justify-between gap-4 py-2" data-guide={guide} data-guide-title={label}>
      <span className="flex min-w-0 flex-col gap-0.5">
        <span className="truncate">{label}</span>
        {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
      </span>
      {children}
    </div>
  );
}
