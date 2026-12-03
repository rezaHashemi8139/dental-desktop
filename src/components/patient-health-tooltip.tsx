import { useState, type ReactNode } from "react";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { listMedicalAlerts, type MedicalAlert } from "@/lib/medical-alerts";
import { BLOOD_TYPE_SYMBOLS, getPatient, type BloodType } from "@/lib/patients";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

interface PatientHealth {
  bloodType: BloodType;
  alerts: MedicalAlert[];
}

/** A patient's blood type and medical alerts over `children`, read again each time it opens. */
export function PatientHealthTooltip({ patientId, children }: { patientId: string; children: ReactNode }) {
  const { t } = useTranslation();
  const [health, setHealth] = useState<PatientHealth | null>(null);

  function load(open: boolean) {
    if (!open) return;
    Promise.all([getPatient(patientId), listMedicalAlerts(patientId)]).then(
      ([patient, alerts]) => setHealth({ bloodType: patient?.bloodType ?? "", alerts }),
      (e) => console.warn("Could not read the patient's blood type and alerts:", e),
    );
  }

  return (
    <Tooltip onOpenChange={load}>
      <TooltipTrigger asChild>{children}</TooltipTrigger>
      <TooltipContent side="bottom" align="start">
        {health ? (
          <div className="flex flex-col gap-1">
            <p>
              <span className="opacity-70">{t("patients.fields.bloodType")}: </span>
              {health.bloodType ? <span dir="ltr">{BLOOD_TYPE_SYMBOLS[health.bloodType]}</span> : t("patients.notGiven")}
            </p>
            <p className="font-medium">{t("patients.alerts.title")}</p>
            {health.alerts.length ? (
              <ul className="flex flex-col gap-0.5 opacity-90">
                {health.alerts.map((alert) => (
                  <li key={alert.entryId} className="wrap-break-word">
                    {t(`patients.alerts.severities.${alert.severity}`)}: {alert.title}
                  </li>
                ))}
              </ul>
            ) : (
              <p className="opacity-90">{t("patients.alerts.empty")}</p>
            )}
          </div>
        ) : (
          <LoaderCircleIcon className="size-4 animate-spin" />
        )}
      </TooltipContent>
    </Tooltip>
  );
}
