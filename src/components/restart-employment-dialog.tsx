import { useState } from "react";
import { LoaderCircleIcon, UserCheckIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { restartEmployment, type Employee } from "@/lib/employment";
import { EmployeeClinicPicker } from "@/components/employee-clinic-picker";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * The clinic owner restarts the employment of an employee whose employment ended
 * (src/lib/employment.ts), at this clinic or at some or all of their own clinics
 * where it ended: a new period starts today in each, and the earlier ones stay in
 * their history. Opened from the employees page.
 */
export function RestartEmploymentDialog({
  employee,
  onOpenChange,
  onRestarted,
}: {
  /** Open while set. */
  employee: Employee | null;
  onOpenChange: (open: boolean) => void;
  onRestarted: (employee: Employee) => void;
}) {
  return (
    <Dialog open={!!employee} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        {/* A new choice each time the dialog opens. */}
        {employee && <RestartChoice employee={employee} onRestarted={onRestarted} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function RestartChoice({
  employee,
  onRestarted,
  onCancel,
}: {
  employee: Employee;
  onRestarted: (employee: Employee) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const [clinicIds, setClinicIds] = useState<string[]>([]);

  async function confirm() {
    setBusy(true);
    setError(null);
    try {
      onRestarted(await restartEmployment(employee.userId, clinicIds));
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <DialogHeader>
        <DialogTitle>{t("employees.restart.title", { name: employee.fullName })}</DialogTitle>
        <DialogDescription>{t("employees.restart.description")}</DialogDescription>
      </DialogHeader>
      <EmployeeClinicPicker userId={employee.userId} status="ended" selected={clinicIds} onSelectedChange={setClinicIds} />
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <DialogFooter>
        <Button variant="outline" onClick={onCancel} disabled={busy}>
          {t("employees.cancel")}
        </Button>
        <Button onClick={confirm} disabled={busy || clinicIds.length === 0} autoFocus>
          {busy ? <LoaderCircleIcon className="animate-spin" /> : <UserCheckIcon data-icon="inline-start" />}
          {busy ? t("employees.restart.working") : t("employees.restart.confirm")}
        </Button>
      </DialogFooter>
    </>
  );
}
