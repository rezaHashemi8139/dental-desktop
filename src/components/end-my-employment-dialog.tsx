import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, LogOutIcon, TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useConnectivity } from "@/auth/connectivity";
import { endMyEmploymentSchema, type EndMyEmploymentValues } from "@/auth/schemas";
import { sessionClosed } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { endMyEmployment, MAX_EMPLOYMENT_REASON } from "@/lib/employment";
import { fieldError } from "@/lib/form";
import { AccountPasswordField } from "@/components/account-password-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * An employee ends their own employment at this clinic (src/lib/employment.ts),
 * after a warning that they lose access to it at once on every computer, and
 * proven with their account password. Only the clinic owner can restart it. Rust
 * then ends the session, and the login screen says why. Opened from the user menu;
 * not for the clinic owner.
 */
export function EndMyEmploymentDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        {/* A new form each time the dialog opens, so the password is typed again. */}
        {open && <EndMyEmploymentForm />}
      </DialogContent>
    </Dialog>
  );
}

function EndMyEmploymentForm() {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const serverReachable = useConnectivity().status.state === "online";
  const {
    register,
    handleSubmit,
    resetField,
    formState: { errors, isSubmitting },
  } = useForm<EndMyEmploymentValues>({
    resolver: zodResolver(endMyEmploymentSchema),
    defaultValues: { reason: "", accountPassword: "" },
  });

  async function submit(values: EndMyEmploymentValues) {
    setError(null);
    try {
      await endMyEmployment(values.accountPassword, values.reason);
      // The session has ended: the app layout now goes to the login screen.
      sessionClosed("employees.self.done");
    } catch (e) {
      setError(toRustMessage(e));
      resetField("accountPassword");
    }
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{t("employees.self.title")}</DialogTitle>
        <DialogDescription>{t("employees.self.description")}</DialogDescription>
      </DialogHeader>
      <Alert variant="destructive">
        <TriangleAlertIcon />
        <AlertDescription>{t("employees.self.warning")}</AlertDescription>
      </Alert>
      <TextareaField
        id="end-my-employment-reason"
        label={t("employees.fields.reason")}
        hint={t("employees.fields.reasonHint")}
        error={fieldError(errors.reason)}
        maxLength={MAX_EMPLOYMENT_REASON}
        rows={3}
        {...register("reason")}
      />
      <AccountPasswordField
        id="end-my-employment-password"
        error={fieldError(errors.accountPassword)}
        {...register("accountPassword")}
      />
      {!serverReachable && (
        <Alert variant="destructive">
          <AlertDescription>{t("employees.errors.needsServer")}</AlertDescription>
        </Alert>
      )}
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <Button type="submit" variant="destructive" disabled={isSubmitting || !serverReachable}>
        {isSubmitting ? <LoaderCircleIcon className="animate-spin" /> : <LogOutIcon data-icon="inline-start" />}
        {isSubmitting ? t("employees.self.working") : t("employees.self.confirm")}
      </Button>
    </form>
  );
}
