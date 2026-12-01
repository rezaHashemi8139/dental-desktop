import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { DatabaseBackupIcon, LoaderCircleIcon, TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { clearDatabaseSchema, type ClearDatabaseValues } from "@/auth/schemas";
import { deactivateInstallation } from "@/auth/setup";
import { sessionClosed } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { AccountPasswordField } from "@/components/account-password-field";
import { ExportDatabaseDialog } from "@/components/export-database-dialog";
import { FormField } from "@/components/form-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * Deactivates this computer for the clinic (owner only, online), freeing its place
 * in the subscription's device limit, and deletes all clinic data on it, so it
 * offers a backup first. Confirmed like clearing the database: the owner types
 * their own username and account password. Rust then ends the session, and the
 * login screen starts the clinic setup. Opened from the settings dialog.
 */
export function DeactivateInstallationDialog({
  open,
  onOpenChange,
  username,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  username: string;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        {/* A new form each time the dialog opens, so the confirmation is typed again. */}
        {open && <DeactivateForm username={username} />}
      </DialogContent>
    </Dialog>
  );
}

function DeactivateForm({ username }: { username: string }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [backupOpen, setBackupOpen] = useState(false);
  const serverReachable = useConnectivity().status.state === "online";
  const {
    register,
    handleSubmit,
    resetField,
    formState: { errors, isSubmitting },
  } = useForm<ClearDatabaseValues>({
    resolver: zodResolver(clearDatabaseSchema(username)),
    defaultValues: { confirmation: "", accountPassword: "" },
  });

  async function submit(values: ClearDatabaseValues) {
    setError(null);
    try {
      await deactivateInstallation(values.accountPassword);
      // The session has ended: the app layout now goes to the login screen.
      sessionClosed("database.deactivate.done");
    } catch (e) {
      setError(toRustMessage(e));
      resetField("accountPassword");
    }
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{t("database.deactivate.title")}</DialogTitle>
        <DialogDescription>{t("database.deactivate.description")}</DialogDescription>
      </DialogHeader>

      <Alert variant="destructive">
        <TriangleAlertIcon />
        <AlertDescription className="flex flex-col items-start gap-2">
          {t("database.deactivate.warning")}
          <Button type="button" variant="outline" size="sm" onClick={() => setBackupOpen(true)}>
            <DatabaseBackupIcon data-icon="inline-start" />
            {t("database.deactivate.backupFirst")}
          </Button>
        </AlertDescription>
      </Alert>
      <ExportDatabaseDialog open={backupOpen} onOpenChange={setBackupOpen} />

      <FormField
        id="deactivate-confirmation"
        label={t("database.clear.confirmLabel", { username })}
        error={fieldError(errors.confirmation)}
        autoComplete="off"
        spellCheck={false}
        autoFocus
        latin
        {...register("confirmation")}
      />
      <AccountPasswordField
        id="deactivate-account-password"
        error={fieldError(errors.accountPassword)}
        {...register("accountPassword")}
      />

      {!serverReachable && (
        <Alert variant="destructive">
          <AlertDescription>{t("database.deactivate.errors.needsServer")}</AlertDescription>
        </Alert>
      )}
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <Button type="submit" variant="destructive" disabled={isSubmitting || !serverReachable}>
        {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
        {isSubmitting ? t("database.deactivate.working") : t("database.deactivate.submit")}
      </Button>
    </form>
  );
}
