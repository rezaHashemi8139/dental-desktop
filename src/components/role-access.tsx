import { CheckIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { isBuiltIn, permissionGroups, type Permission, type PermissionCatalog, type Role } from "@/lib/roles";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * What a role lets its users do, and what not, in plain words by part of the app.
 * Shown before a role is saved, and for any role or employee on the roles page
 * (src/pages/roles-page.tsx).
 */

/** The name to show for a role: its own, or the built-in one's in the language in use. */
export function useRoleName() {
  const { t } = useTranslation();
  return (role: Role) => role.name || (isBuiltIn(role) ? t(`roles.${role.id}`) : "");
}

/** Every permission of the catalog by part of the app, each marked as granted or not. */
export function RoleAccessSummary({ catalog, permissions }: { catalog: PermissionCatalog; permissions: Permission[] }) {
  const { t } = useTranslation();
  const granted = new Set(permissions);
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-muted-foreground">
        {t("roles.summary.count", { count: granted.size, total: catalog.permissions.length })}
      </p>
      <div className="grid gap-3 sm:grid-cols-2">
        {permissionGroups(catalog).map(({ group, permissions: items }) => (
          <section key={group} className="flex flex-col gap-1 rounded-lg border p-3">
            <h4 className="text-sm font-medium">{t(`roles.groups.${group}`)}</h4>
            <ul className="flex flex-col gap-1 text-sm">
              {items.map(({ key }) => (
                <li key={key} className="flex items-start gap-2">
                  {granted.has(key) ? (
                    <CheckIcon className="mt-0.5 size-4 shrink-0 text-emerald-600 dark:text-emerald-400" aria-label={t("roles.summary.allowed")} />
                  ) : (
                    <XIcon className="mt-0.5 size-4 shrink-0 text-muted-foreground" aria-label={t("roles.summary.notAllowed")} />
                  )}
                  <span className={granted.has(key) ? undefined : "text-muted-foreground"}>{t(`roles.permissions.${key}`)}</span>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
    </div>
  );
}

/** A role's access (or an employee's, through their role) in a dialog of its own. */
export function RoleAccessDialog({
  open,
  onOpenChange,
  title,
  description,
  catalog,
  permissions,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description: string;
  catalog: PermissionCatalog;
  permissions: Permission[];
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        <RoleAccessSummary catalog={catalog} permissions={permissions} />
      </DialogContent>
    </Dialog>
  );
}
