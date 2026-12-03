import { useEffect, useState, type MouseEvent, type ReactNode } from "react";
import { CakeIcon, MonitorOffIcon, SettingsIcon, Trash2Icon, UserPlusIcon } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTranslation } from "react-i18next";
// Kept up to date by `pnpm build` (scripts/build.mjs), together with tauri.conf.json and Cargo.toml.
import { version } from "../../package.json";
import { useConnectivity } from "@/auth/connectivity";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { setWorkHoursEnabled, useClinicSettings } from "@/lib/clinic-settings";
import { deletePendingMember, listPendingMembers, setMemberDoctor, type PendingMember } from "@/lib/members";
import { listLocalUsers, type LocalUser } from "@/lib/patients";
import { useSyncStatus } from "@/lib/sync";
import { CalendarSwitcher } from "@/components/calendar-switcher";
import { CurrencySwitcher } from "@/components/currency-switcher";
import { DeactivateInstallationDialog } from "@/components/deactivate-installation-dialog";
import { LanguageSwitcher } from "@/components/language-switcher";
import { MemberBirthDateDialog } from "@/components/member-birth-date-dialog";
import { MemberDialog } from "@/components/member-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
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
 * Roles that may change the clinic's settings choose the currency and turn the
 * clinic's optional parts on or off here; a clinic admin whose role allows it adds
 * users, marks the doctors among them and sets their birth dates.
 */
export function SettingsDialog() {
  const { t } = useTranslation();
  const session = useSession();

  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button variant="outline" size="icon-sm" aria-label={t("settings.label")} title={t("settings.label")}>
          <SettingsIcon />
        </Button>
      </DialogTrigger>
      {/* No description: the title says it all. */}
      <DialogContent aria-describedby={undefined} className="max-h-[calc(100svh-2rem)] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t("settings.title")}</DialogTitle>
        </DialogHeader>

        <SettingsSection title={t("settings.region")}>
          <SettingsRow label={t("language.label")}>
            <LanguageSwitcher />
          </SettingsRow>
          <SettingsRow label={t("calendar.label")}>
            <CalendarSwitcher />
          </SettingsRow>
          {can(session, "settings.clinic") && (
            <SettingsRow label={t("currency.label")}>
              <CurrencySwitcher />
            </SettingsRow>
          )}
        </SettingsSection>

        <ClinicSection />
        <UsersSection />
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

/** The clinic's optional parts (src/lib/clinic-settings.ts): managers only, while the clinic is open. */
function ClinicSection() {
  const { t } = useTranslation();
  const session = useSession();
  const settings = useClinicSettings();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  if (!settings || !can(session, "settings.clinic")) return null;

  async function toggleWorkHours(enabled: boolean) {
    setBusy(true);
    try {
      await setWorkHoursEnabled(enabled);
      setError(null);
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <SettingsSection title={t("settings.clinic.title")}>
      <SettingsRow label={t("settings.clinic.workHours")} hint={t("settings.clinic.workHoursHint")}>
        <Switch
          checked={settings.workHoursEnabled}
          onCheckedChange={toggleWorkHours}
          disabled={busy}
          aria-label={t("settings.clinic.workHours")}
        />
      </SettingsRow>
      {error && (
        <Alert variant="destructive" className="mt-2">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
    </SettingsSection>
  );
}

/**
 * The users of this computer, whether each is a doctor, their birth dates, and
 * adding a new user: clinic admins only, while the clinic is open, each as their role
 * allows. All need the server.
 */
function UsersSection() {
  const { t } = useTranslation();
  const session = useSession();
  const canEdit = can(session, "employees.edit");
  const canAdd = can(session, "employees.add");
  const usable = !!session?.isAdmin && !session.locked && !session.billing && (canEdit || canAdd);
  const [users, setUsers] = useState<LocalUser[]>([]);
  // Users added without the server, until a sync sends them.
  const [pending, setPending] = useState<PendingMember[]>([]);
  const [error, setError] = useState<RustMessage | null>(null);
  // The user whose doctor flag is being saved, or the pending user being deleted.
  const [saving, setSaving] = useState<string | null>(null);
  const [open, setOpen] = useState<{ kind: "member" } | { kind: "birthDate"; user: LocalUser } | null>(null);
  // A sync may send pending users, who then become users of this computer.
  const sync = useSyncStatus();

  const reload = () => {
    Promise.all([listLocalUsers(), canAdd ? listPendingMembers() : []]).then(
      ([list, waiting]) => {
        setUsers(list);
        setPending(waiting);
        setError(null);
      },
      (e) => setError(toRustMessage(e)),
    );
  };
  useEffect(() => {
    if (usable) reload();
  }, [usable, canAdd, sync.pending, sync.rejected, sync.lastSyncedAt]);
  if (!usable) return null;

  async function removePending(member: PendingMember) {
    setSaving(member.id);
    setError(null);
    try {
      await deletePendingMember(member.id);
      reload();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setSaving(null);
    }
  }

  async function setDoctor(user: LocalUser, isDoctor: boolean) {
    setSaving(user.id);
    setError(null);
    try {
      await setMemberDoctor(user.id, isDoctor);
      reload();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setSaving(null);
    }
  }

  return (
    <SettingsSection title={t("settings.users.title")}>
      {users.map((user) => (
        <SettingsRow
          key={user.id}
          label={user.fullName || user.username}
          hint={user.username ? undefined : t("members.notRegistered")}
        >
          <div className="flex shrink-0 items-center gap-3">
            <Label className="text-xs font-normal text-muted-foreground">
              <Switch
                checked={user.isDoctor}
                disabled={!canEdit || saving === user.id}
                onCheckedChange={(checked) => setDoctor(user, checked)}
              />
              {t("members.doctor.label")}
            </Label>
            {canEdit && (
              <Button variant="outline" size="sm" onClick={() => setOpen({ kind: "birthDate", user })}>
                <CakeIcon data-icon="inline-start" />
                {t("members.birthDate.open")}
              </Button>
            )}
          </div>
        </SettingsRow>
      ))}
      {pending.map((member) => (
        <SettingsRow
          key={member.id}
          label={member.fullName}
          hint={member.error ? translateMessage(member.error) : t("members.pending.waiting")}
        >
          <Button
            variant="ghost"
            size="icon-xs"
            aria-label={t("members.pending.delete")}
            title={t("members.pending.delete")}
            disabled={saving === member.id}
            onClick={() => removePending(member)}
          >
            <Trash2Icon />
          </Button>
        </SettingsRow>
      ))}
      <div className="flex flex-col gap-2 py-2">
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        {canAdd && (
          <Button size="sm" className="self-start" onClick={() => setOpen({ kind: "member" })}>
            <UserPlusIcon data-icon="inline-start" />
            {t("members.add")}
          </Button>
        )}
      </div>

      <MemberBirthDateDialog
        open={open?.kind === "birthDate"}
        onOpenChange={(next) => !next && setOpen(null)}
        user={open?.kind === "birthDate" ? open.user : null}
        onSaved={() => {
          setOpen(null);
          reload();
        }}
      />
      <MemberDialog open={open?.kind === "member"} onOpenChange={(next) => !next && setOpen(null)} onCreated={reload} />
    </SettingsSection>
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
      <SettingsRow label={t("database.deactivate.title")} hint={blocked ?? t("database.deactivate.summary")}>
        <Button variant="destructive" size="sm" disabled={blocked !== null} onClick={() => setOpen(true)}>
          <MonitorOffIcon data-icon="inline-start" />
          {t("database.deactivate.open")}
        </Button>
      </SettingsRow>
      <DeactivateInstallationDialog open={open} onOpenChange={setOpen} username={session.username} />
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

function SettingsRow({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-4 py-2">
      <span className="flex min-w-0 flex-col gap-0.5">
        <span className="truncate">{label}</span>
        {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
      </span>
      {children}
    </div>
  );
}
