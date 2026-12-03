import { useEffect, useState, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import { FormField } from "@/components/form-field";

type PasswordFieldProps = Omit<ComponentProps<typeof FormField>, "type" | "latin" | "warning">;

const CAPS_LOCK_EVENTS = ["keydown", "keyup", "mousedown"] as const;

/** Whether Caps Lock is on, as of the user's last key press or click. */
function useCapsLock(): boolean {
  const [capsLock, setCapsLock] = useState(false);
  useEffect(() => {
    const update = (event: KeyboardEvent | MouseEvent) => setCapsLock(event.getModifierState("CapsLock"));
    CAPS_LOCK_EVENTS.forEach((type) => window.addEventListener(type, update));
    return () => CAPS_LOCK_EVENTS.forEach((type) => window.removeEventListener(type, update));
  }, []);
  return capsLock;
}

/** A password input that warns, while it has focus, that Caps Lock is on. */
export function PasswordField({ onFocus, onBlur, ...props }: PasswordFieldProps) {
  const { t } = useTranslation();
  const capsLock = useCapsLock();
  const [focused, setFocused] = useState(false);
  return (
    <FormField
      type="password"
      latin
      warning={focused && capsLock ? t("auth.capsLockOn") : undefined}
      onFocus={(e) => {
        setFocused(true);
        onFocus?.(e);
      }}
      onBlur={(e) => {
        setFocused(false);
        onBlur?.(e);
      }}
      {...props}
    />
  );
}
