import { useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { signUp } from "@/auth/session";
import { registerSchema, type RegisterValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { FormField } from "@/components/form-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

/** The server's answer when a clinic added an account for this identification code. */
const CLAIM_CODE_REQUIRED = "auth.errors.claimCodeRequired";

interface RegisterFormProps {
  /** The account exists now; `password` is what was just typed, for the first start's clinic step. */
  onRegistered: (username: string, password: string) => Promise<void> | void;
}

export function RegisterForm({ onRegistered }: RegisterFormProps) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  // Shown once the server asks for it, and kept from then on.
  const [askClaimCode, setAskClaimCode] = useState(false);
  const {
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<RegisterValues>({
    resolver: zodResolver(registerSchema),
    defaultValues: {
      fullName: "",
      identityCode: "",
      phone: "",
      email: "",
      username: "",
      password: "",
      confirmPassword: "",
      claimCode: "",
    },
  });

  // `values` are already checked and trimmed by the schema.
  async function submit(values: RegisterValues) {
    setError(null);
    try {
      await signUp({
        username: values.username,
        password: values.password,
        fullName: values.fullName,
        identity: values.identityCode,
        phone: values.phone,
        email: values.email,
        claimCode: values.claimCode,
      });
    } catch (e) {
      const message = toRustMessage(e);
      if (message.key === CLAIM_CODE_REQUIRED) setAskClaimCode(true);
      setError(message);
      return;
    }
    // Kept busy until the next screen is ready.
    await onRegistered(values.username, values.password);
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <FormField
        id="register-full-name"
        label={t("auth.fields.fullName")}
        error={fieldError(errors.fullName)}
        autoComplete="name"
        maxLength={100}
        autoFocus
        {...register("fullName")}
      />
      <FormField
        id="register-identity-code"
        label={t("setup.fields.identityCode")}
        hint={t("setup.hints.identityCode")}
        error={fieldError(errors.identityCode)}
        maxLength={24}
        latin
        {...register("identityCode")}
      />
      {askClaimCode && (
        <FormField
          id="register-claim-code"
          label={t("auth.fields.claimCode")}
          hint={t("auth.hints.claimCode")}
          error={fieldError(errors.claimCode)}
          autoComplete="off"
          maxLength={32}
          autoFocus
          latin
          {...register("claimCode")}
        />
      )}
      <FormField
        id="register-phone"
        type="tel"
        label={t("setup.fields.ownerPhone")}
        error={fieldError(errors.phone)}
        autoComplete="tel"
        maxLength={16}
        latin
        {...register("phone")}
      />
      <FormField
        id="register-email"
        type="email"
        label={t("setup.fields.ownerEmail")}
        error={fieldError(errors.email)}
        autoComplete="email"
        maxLength={254}
        latin
        {...register("email")}
      />
      <FormField
        id="register-username"
        label={t("auth.fields.username")}
        hint={t("auth.hints.username")}
        error={fieldError(errors.username)}
        autoComplete="username"
        maxLength={32}
        latin
        {...register("username")}
      />
      <FormField
        id="register-password"
        type="password"
        label={t("auth.fields.password")}
        hint={t("auth.hints.password")}
        error={fieldError(errors.password)}
        autoComplete="new-password"
        latin
        {...register("password")}
      />
      <FormField
        id="register-confirm-password"
        type="password"
        label={t("auth.fields.confirmPassword")}
        error={fieldError(errors.confirmPassword)}
        autoComplete="new-password"
        latin
        {...register("confirmPassword")}
      />

      <Button type="submit" disabled={isSubmitting}>
        {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
        {isSubmitting ? t("auth.register.working") : t("auth.register.submit")}
      </Button>
    </form>
  );
}
