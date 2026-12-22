import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import {
  ArrowRightIcon,
  CalculatorIcon,
  ConciergeBellIcon,
  FilePlusIcon,
  HandHelpingIcon,
  LoaderCircleIcon,
  SearchIcon,
  StethoscopeIcon,
  UsersIcon,
  type LucideIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { roleSchema, type RoleValues } from "@/auth/schemas";
import { useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import {
  grant,
  isOffered,
  permissionGroups,
  revoke,
  ROLE_DESCRIPTION_MAX,
  ROLE_NAME_MAX,
  saveRole,
  type Permission,
  type PermissionCatalog,
  type PermissionGroup,
  type PermissionInfo,
  type RoleTemplate,
} from "@/lib/roles";
import { FormField } from "@/components/form-field";
import { RoleAccessSummary } from "@/components/role-access";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** What the editor opens with: a role to change (`id`), or a new one (`id` null), maybe a copy of another. */
export interface RoleDraft {
  id: string | null;
  name: string;
  description: string;
  permissions: Permission[];
}

/** What the editor opens with: a draft, or `NEW_ROLE` to first pick what a new role starts from. */
export const NEW_ROLE = "new";

/** DESIGN-043: each AI permission is granted on its own, so its group has no all-switch. */
const GROUP_WITHOUT_SWITCH: PermissionGroup = "ai";

const TEMPLATE_ICONS: Record<RoleTemplate["key"], LucideIcon> = {
  doctor: StethoscopeIcon,
  assistant: HandHelpingIcon,
  receptionist: ConciergeBellIcon,
  accountant: CalculatorIcon,
  staff: UsersIcon,
};

/**
 * Creates or edits a role. A new one first picks a ready-made role or an empty
 * one; then come its name, description and permissions, grouped by part of the
 * app with a switch per group and a search; then a review of what it will and
 * will not allow, before it is saved. Picking a permission also picks the ones it
 * needs. Only permissions the user has can be given.
 * Opened from the roles page (src/pages/roles-page.tsx).
 */
export function RoleEditorDialog({
  open,
  onOpenChange,
  draft,
  catalog,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  draft: RoleDraft | typeof NEW_ROLE | null;
  catalog: PermissionCatalog;
  onSaved: () => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-2xl">
        {/* A new editor each time the dialog opens. */}
        {open && draft && <RoleEditor draft={draft} catalog={catalog} onSaved={onSaved} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function RoleEditor({
  draft,
  catalog,
  onSaved,
  onCancel,
}: {
  draft: RoleDraft | typeof NEW_ROLE;
  catalog: PermissionCatalog;
  onSaved: () => void;
  onCancel: () => void;
}) {
  const [picked, setPicked] = useState(draft === NEW_ROLE ? null : draft);
  if (!picked) return <RoleStartPicker catalog={catalog} onPick={setPicked} onCancel={onCancel} />;
  return <RoleForm draft={picked} catalog={catalog} onSaved={onSaved} onCancel={onCancel} />;
}

/** The first step of a new role: a ready-made role to start from, or an empty one. */
function RoleStartPicker({
  catalog,
  onPick,
  onCancel,
}: {
  catalog: PermissionCatalog;
  onPick: (draft: RoleDraft) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const session = useSession();
  if (!session) return null;

  const total = catalog.permissions.length;
  const templates = catalog.templates.map((template) => ({
    template,
    name: t(`roles.templates.${template.key}.name`),
    description: t(`roles.templates.${template.key}.description`),
    // Only what the user may give; what that needs comes along.
    permissions: grant(catalog, [], template.permissions.filter((key) => session.permissions.includes(key))),
  }));

  return (
    <div className="flex flex-col gap-4">
      <DialogHeader>
        <DialogTitle>{t("roles.editor.addTitle")}</DialogTitle>
        <DialogDescription>{t("roles.editor.pickDescription")}</DialogDescription>
      </DialogHeader>
      <div className="grid gap-2 sm:grid-cols-2">
        {templates.map(({ template, name, description, permissions }) => (
          <StartChoice
            key={template.key}
            icon={TEMPLATE_ICONS[template.key]}
            title={name}
            description={description}
            count={t("roles.summary.count", { count: permissions.length, total })}
            onClick={() => onPick({ id: null, name, description, permissions })}
          />
        ))}
        <StartChoice
          icon={FilePlusIcon}
          title={t("roles.editor.fromScratch")}
          description={t("roles.editor.fromScratchHint")}
          onClick={() => onPick({ id: null, name: "", description: "", permissions: [] })}
        />
      </div>
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel}>
          {t("roles.editor.cancel")}
        </Button>
      </DialogFooter>
    </div>
  );
}

/** One card of the start picker. */
function StartChoice({
  icon: Icon,
  title,
  description,
  count,
  onClick,
}: {
  icon: LucideIcon;
  title: string;
  description: string;
  /** How many permissions it starts with; none for an empty role. */
  count?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="flex items-start gap-3 rounded-lg border p-3 text-start transition-colors outline-none hover:border-primary/50 hover:bg-muted/50 focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50"
      onClick={onClick}
    >
      <span className="flex size-9 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
        <Icon className="size-5" />
      </span>
      <span className="flex min-w-0 flex-col gap-1">
        <span className="text-sm font-medium">{title}</span>
        <span className="text-xs text-muted-foreground">{description}</span>
        {count && <span className="text-xs text-muted-foreground tabular-nums">{count}</span>}
      </span>
    </button>
  );
}

function RoleForm({
  draft,
  catalog,
  onSaved,
  onCancel,
}: {
  draft: RoleDraft;
  catalog: PermissionCatalog;
  onSaved: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const session = useSession();
  const [permissions, setPermissions] = useState(draft.permissions);
  const [query, setQuery] = useState("");
  const [reviewing, setReviewing] = useState<RoleValues | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    register,
    handleSubmit,
    formState: { errors },
  } = useForm<RoleValues>({
    resolver: zodResolver(roleSchema),
    defaultValues: { name: draft.name, description: draft.description },
  });
  if (!session) return null;

  const mine = (key: Permission) => session.permissions.includes(key);
  const label = (key: Permission) => t(`roles.permissions.${key}`);
  const search = query.trim().toLocaleLowerCase();
  const groups = permissionGroups(catalog)
    .map(({ group, permissions: items }) => ({
      group,
      title: t(`roles.groups.${group}`),
      items: items.filter(
        ({ key }) => !search || `${t(`roles.groups.${group}`)} ${label(key)}`.toLocaleLowerCase().includes(search),
      ),
    }))
    .filter(({ items }) => items.length > 0);

  const toggle = (items: PermissionInfo[], on: boolean) => {
    const keys = items.map(({ key }) => key).filter(mine);
    setPermissions((current) => (on ? grant(catalog, current, keys) : revoke(catalog, current, keys)));
  };

  async function save(values: RoleValues) {
    setSaving(true);
    setError(null);
    try {
      await saveRole(draft.id, { ...values, permissions });
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
      setSaving(false);
    }
  }

  if (reviewing) {
    return (
      <div className="flex flex-col gap-4">
        <DialogHeader>
          <DialogTitle>{t("roles.editor.reviewTitle", { name: reviewing.name })}</DialogTitle>
          <DialogDescription>{reviewing.description || t("roles.editor.reviewDescription")}</DialogDescription>
        </DialogHeader>
        <RoleAccessSummary catalog={catalog} permissions={permissions} />
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => setReviewing(null)} disabled={saving}>
            {t("roles.editor.back")}
          </Button>
          <Button type="button" onClick={() => save(reviewing)} disabled={saving}>
            {saving && <LoaderCircleIcon className="animate-spin" />}
            {saving ? t("roles.editor.saving") : t("roles.editor.save")}
          </Button>
        </DialogFooter>
      </div>
    );
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(setReviewing)} noValidate>
      <DialogHeader>
        <DialogTitle>{draft.id ? t("roles.editor.editTitle") : t("roles.editor.addTitle")}</DialogTitle>
        <DialogDescription>{t("roles.editor.description")}</DialogDescription>
      </DialogHeader>

      <FormField
        id="role-name"
        label={t("roles.fields.name")}
        error={fieldError(errors.name)}
        maxLength={ROLE_NAME_MAX}
        autoFocus
        {...register("name")}
      />
      <TextareaField
        id="role-description"
        label={t("roles.fields.description")}
        hint={t("roles.hints.description")}
        error={fieldError(errors.description)}
        maxLength={ROLE_DESCRIPTION_MAX}
        rows={2}
        {...register("description")}
      />

      <div className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Label className="text-sm">{t("roles.fields.permissions")}</Label>
          <span className="text-xs text-muted-foreground">
            {t("roles.summary.count", { count: permissions.length, total: catalog.permissions.length })}
          </span>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-48 flex-1">
            <SearchIcon className="pointer-events-none absolute start-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="ps-8"
              type="search"
              placeholder={t("roles.editor.search")}
              aria-label={t("roles.editor.search")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button type="button" variant="outline" size="sm" onClick={() => toggle(catalog.permissions, true)}>
            {t("roles.editor.selectAll")}
          </Button>
          <Button type="button" variant="outline" size="sm" onClick={() => setPermissions([])}>
            {t("roles.editor.clearAll")}
          </Button>
        </div>

        {groups.length === 0 && <p className="text-sm text-muted-foreground">{t("roles.editor.noMatch")}</p>}
        {groups.map(({ group, title, items }) => {
          const on = items.filter(({ key }) => permissions.includes(key)).length;
          return (
            <section key={group} className="rounded-lg border">
              <div className="flex items-center justify-between gap-3 border-b bg-muted/40 px-3 py-2">
                <h4 className="text-sm font-medium">{title}</h4>
                <div className="flex items-center gap-2 text-xs text-muted-foreground">
                  <span className="tabular-nums">{t("roles.editor.groupCount", { count: on, total: items.length })}</span>
                  {group !== GROUP_WITHOUT_SWITCH && (
                    <Switch
                      checked={on === items.length}
                      disabled={!items.some(({ key }) => mine(key))}
                      onCheckedChange={(checked) => toggle(items, checked)}
                      aria-label={t("roles.editor.toggleGroup", { group: title })}
                    />
                  )}
                </div>
              </div>
              <ul className="flex flex-col divide-y">
                {items.map((info) => (
                  <PermissionRow
                    key={info.key}
                    info={info}
                    checked={permissions.includes(info.key)}
                    notYours={!mine(info.key)}
                    offered={isOffered(info, permissions)}
                    onChange={(checked) => toggle([info], checked)}
                  />
                ))}
              </ul>
            </section>
          );
        })}
      </div>

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel}>
          {t("roles.editor.cancel")}
        </Button>
        <Button type="submit">
          {t("roles.editor.review")}
          <ArrowRightIcon data-icon="inline-end" className="rtl:rotate-180" />
        </Button>
      </DialogFooter>
    </form>
  );
}

/** One permission: its checkbox, its name, and what it needs or why it cannot be given. */
function PermissionRow({
  info,
  checked,
  notYours,
  offered,
  onChange,
}: {
  info: PermissionInfo;
  checked: boolean;
  /** The user does not have it, so cannot give it. */
  notYours: boolean;
  /** False for an assistant permission while its app permission is off. */
  offered: boolean;
  onChange: (checked: boolean) => void;
}) {
  const { t } = useTranslation();
  const id = `permission-${info.key}`;
  const disabled = notYours || !offered;
  const hint = notYours
    ? t("roles.editor.notYours")
    : !offered && info.paired
      ? t("roles.editor.needsPaired", { name: t(`roles.permissions.${info.paired}`) })
      : info.requires.length > 0
      ? t("roles.editor.requires", { names: info.requires.map((key) => t(`roles.permissions.${key}`)).join(t("roles.editor.listSeparator")) })
      : null;
  return (
    <li className="flex items-start gap-3 px-3 py-2">
      <Checkbox id={id} className="mt-0.5" checked={checked} disabled={disabled} onCheckedChange={(next) => onChange(next === true)} />
      <Label htmlFor={id} className="flex flex-col items-start gap-1 leading-snug font-normal">
        <span>{t(`roles.permissions.${info.key}`)}</span>
        {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
      </Label>
    </li>
  );
}
