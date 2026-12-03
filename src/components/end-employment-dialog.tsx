import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, TriangleAlertIcon, UserXIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { endEmploymentSchema, type EndEmploymentValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { endEmployment, MAX_EMPLOYMENT_REASON, type Employee } from "@/lib/employment";
import { fieldError } from "@/lib/form";
import { EmployeeClinicPicker } from "@/components/employee-clinic-picker";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * The clinic owner ends an employee's employment (src/lib/employment.ts) at this
 * clinic, or at some or all of their own clinics where the employee works, with an
 * optional reason kept in their history. The employee loses access to those clinics
 * at once on every computer; their account and other clinics stay. Opened from the
 * employees page.
 */
export function EndEmploymentDialog({
  employee,
  onOpenChange,
  onEnded,
}: {
  /** Open while set. */
  employee: Employee | null;
  onOpenChange: (open: boolean) => void;
  onEnded: (employee: Employee) => void;
}) {
  return (
    <Dialog open={!!employee} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {/* A new form each time the dialog opens. */}
        {employee && <EndEmploymentForm employee={employee} onEnded={onEnded} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function EndEmploymentForm({
  employee,
  onEnded,
  onCancel,
}: {
  employee: Employee;
  onEnded: (employee: Employee) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [clinicIds, setClinicIds] = useState<string[]>([]);
  const {
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<EndEmploymentValues>({ resolver: zodResolver(endEmploymentSchema), defaultValues: { reason: "" } });

  async function submit(values: EndEmploymentValues) {
    setError(null);
    try {
      onEnded(await endEmployment(employee.userId, clinicIds, values.reason));
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{t("employees.end.title", { name: employee.fullName })}</DialogTitle>
        <DialogDescription>{t("employees.end.description")}</DialogDescription>
      </DialogHeader>
      <Alert variant="destructive">
        <TriangleAlertIcon />
        <AlertDescription>{t("employees.end.warning")}</AlertDescription>
      </Alert>
      <EmployeeClinicPicker userId={employee.userId} status="active" selected={clinicIds} onSelectedChange={setClinicIds} />
      <TextareaField
        id="end-employment-reason"
        label={t("employees.fields.reason")}
        hint={t("employees.fields.reasonHint")}
        error={fieldError(errors.reason)}
        maxLength={MAX_EMPLOYMENT_REASON}
        rows={3}
        {...register("reason")}
      />
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel} disabled={isSubmitting}>
          {t("employees.cancel")}
        </Button>
        <Button type="submit" variant="destructive" disabled={isSubmitting || clinicIds.length === 0}>
          {isSubmitting ? <LoaderCircleIcon className="animate-spin" /> : <UserXIcon data-icon="inline-start" />}
          {isSubmitting ? t("employees.end.working") : t("employees.end.confirm")}
        </Button>
      </DialogFooter>
    </form>
  );
}
