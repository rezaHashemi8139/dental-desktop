import { useTranslation } from "react-i18next";
import { localIsoDate } from "@/i18n/calendar";
import type { LocalUser } from "@/lib/patients";
import { useTreatmentTypes } from "@/lib/treatment-types";

export interface FieldOption {
  value: string;
  label: string;
}

/**
 * The doctors among `users`, plus `named` when a record already names someone who is no longer a doctor
 * or not known here. Shared by the treatment and appointment forms and the close-visit page.
 */
export function useDoctorOptions(users: LocalUser[], named?: string | null): FieldOption[] {
  const { t } = useTranslation();
  const name = (user: LocalUser) => user.fullName || user.username;
  const options = users.filter((user) => user.isDoctor).map((user) => ({ value: user.id, label: name(user) }));
  if (named && !options.some((option) => option.value === named)) {
    const user = users.find((candidate) => candidate.id === named);
    options.push({ value: named, label: user ? name(user) : t("treatments.performedByUnknown") });
  }
  return options;
}

/**
 * The active treatment types, plus `kept` when a treatment already has one that is no longer active or not
 * pulled yet; `noActiveTypes` once the types are loaded and none is active.
 */
export function useTreatmentTypeOptions(kept?: string | null): { options: FieldOption[]; noActiveTypes: boolean } {
  const { t } = useTranslation();
  const types = useTreatmentTypes();
  const options = (types ?? []).filter((type) => type.active).map((type) => ({ value: type.id, label: type.name }));
  if (kept && !options.some((option) => option.value === kept)) {
    const type = types?.find((candidate) => candidate.id === kept);
    options.push({ value: kept, label: type ? t("treatments.typeInactive", { name: type.name }) : t("treatments.typeMissing") });
  }
  return { options, noActiveTypes: types !== null && !types.some((type) => type.active) };
}

/**
 * When a treatment picked for day `iso` took place: its earlier time if that day
 * did not change, now if it is today, otherwise noon of that day (local time).
 */
export function performedAt(iso: string, previous?: number): number {
  if (previous !== undefined && localIsoDate(previous) === iso) return previous;
  if (localIsoDate(Date.now()) === iso) return Date.now();
  const [year, month, day] = iso.split("-").map(Number);
  return new Date(year, month - 1, day, 12).getTime();
}
