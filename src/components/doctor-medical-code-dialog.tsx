import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, StethoscopeIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { doctorMedicalCodeSchema, type DoctorMedicalCodeValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import type { Employee } from "@/lib/employment";
import { fieldError } from "@/lib/form";
import { setMemberDoctor } from "@/lib/members";
import { FormField } from "@/components/form-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

/**
 * The clinic owner marks a registered colleague with no medical council code on
 * file as a doctor (src/lib/members.ts): a doctor needs one, so it is asked for
 * here. Opened from the employees page.
 */
export function DoctorMedicalCodeDialog({
  employee,
  onOpenChange,
  onSaved,
}: {
  /** Open while set. */
  employee: Employee | null;
  onOpenChange: (open: boolean) => void;
  onSaved: () => void;
}) {
  return (
    <Dialog open={!!employee} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {/* An empty field each time the dialog opens. */}
        {employee && <MedicalCodeForm employee={employee} onSaved={onSaved} />}
      </DialogContent>
    </Dialog>
  );
}

function MedicalCodeForm({ employee, onSaved }: { employee: Employee; onSaved: () => void }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const {
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<DoctorMedicalCodeValues>({
    resolver: zodResolver(doctorMedicalCodeSchema),
    defaultValues: { medicalCode: "" },
  });

  // `values` are already checked and trimmed by the schema.
  async function submit(values: DoctorMedicalCodeValues) {
    setError(null);
    try {
      await setMemberDoctor(employee.userId, true, values.medicalCode);
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <>
      <DialogHeader>
        <DialogTitle>{t("members.medicalCode.dialog.title", { name: employee.fullName })}</DialogTitle>
        <DialogDescription>{t("members.medicalCode.dialog.description")}</DialogDescription>
      </DialogHeader>
      <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
        <FormField
          id="doctor-medical-code"
          label={t("members.medicalCode.label")}
          error={fieldError(errors.medicalCode)}
          autoComplete="off"
          maxLength={32}
          latin
          autoFocus
          {...register("medicalCode")}
        />
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <DialogClose asChild>
            <Button type="button" variant="outline" disabled={isSubmitting}>
              {t("employees.cancel")}
            </Button>
          </DialogClose>
          <Button type="submit" disabled={isSubmitting}>
            {isSubmitting ? <LoaderCircleIcon className="animate-spin" /> : <StethoscopeIcon data-icon="inline-start" />}
            {isSubmitting ? t("workHours.dialog.saving") : t("members.medicalCode.dialog.confirm")}
          </Button>
        </DialogFooter>
      </form>
    </>
  );
}
