import type { ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { useCapsLock } from "@/lib/caps-lock";
import { FormField } from "@/components/form-field";

type PasswordFieldProps = Omit<ComponentProps<typeof FormField>, "type" | "latin" | "warning">;

/** A password input that warns while Caps Lock is on. */
export function PasswordField(props: PasswordFieldProps) {
  const { t } = useTranslation();
  const capsLock = useCapsLock();
  return <FormField type="password" latin warning={capsLock ? t("auth.capsLockOn") : undefined} {...props} />;
}
