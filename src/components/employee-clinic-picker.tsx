import { useEffect, useState } from "react";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { employeeClinics, type EmployeeClinic, type EmploymentStatus } from "@/lib/employment";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";

/**
 * Which of the owner's clinics an employment action applies to: the employee's
 * clinics whose status is `status` (active ones to end, ended ones to restart).
 * This clinic is chosen at first; the others, or all at once, can be added. Shows
 * nothing more when this clinic is the only one. Used by the end and restart
 * employment dialogs.
 */
export function EmployeeClinicPicker({
  userId,
  status,
  selected,
  onSelectedChange,
}: {
  userId: string;
  status: EmploymentStatus;
  selected: string[];
  onSelectedChange: (clinicIds: string[]) => void;
}) {
  const { t } = useTranslation();
  const [clinics, setClinics] = useState<EmployeeClinic[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  useEffect(() => {
    let current = true;
    employeeClinics(userId)
      .then((all) => {
        if (!current) return;
        const choosable = all.filter((clinic) => clinic.status === status);
        setClinics(choosable);
        onSelectedChange(choosable.filter((clinic) => clinic.current).map((clinic) => clinic.clinicId));
      })
      .catch((e) => current && setError(toRustMessage(e)));
    return () => {
      current = false;
    };
    // Loaded once per employee: the parent's callback may change on every render.
  }, [userId, status]);

  if (error) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }
  if (!clinics) {
    return (
      <p className="flex items-center gap-2 text-sm text-muted-foreground">
        <LoaderCircleIcon className="size-4 animate-spin" />
        {t("employees.clinics.loading")}
      </p>
    );
  }
  if (clinics.length <= 1) return null;

  const allIds = clinics.map((clinic) => clinic.clinicId);
  const toggle = (clinicId: string, checked: boolean) =>
    onSelectedChange(checked ? [...selected, clinicId] : selected.filter((id) => id !== clinicId));
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-2 text-sm font-medium">{t("employees.clinics.label")}</legend>
      <ul className="flex flex-col divide-y rounded-lg border">
        <li className="flex items-center gap-2 bg-muted/40 px-3 py-2 text-sm">
          <Checkbox
            id="employee-clinics-all"
            checked={selected.length === allIds.length}
            onCheckedChange={(checked) => onSelectedChange(checked === true ? allIds : [])}
          />
          <Label htmlFor="employee-clinics-all">{t("employees.clinics.all", { count: allIds.length })}</Label>
        </li>
        {clinics.map((clinic) => {
          const id = `employee-clinic-${clinic.clinicId}`;
          return (
            <li key={clinic.clinicId} className="flex items-center gap-2 px-3 py-2 text-sm">
              <Checkbox
                id={id}
                checked={selected.includes(clinic.clinicId)}
                onCheckedChange={(checked) => toggle(clinic.clinicId, checked === true)}
              />
              <Label htmlFor={id} className="font-normal">
                {clinic.current ? t("employees.clinics.current", { name: clinic.name }) : clinic.name}
              </Label>
            </li>
          );
        })}
      </ul>
      {selected.length === 0 && <p className="text-xs text-destructive">{t("employees.clinics.noneSelected")}</p>}
    </fieldset>
  );
}
