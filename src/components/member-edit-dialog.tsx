import { useEffect, useState } from "react";
import { useForm } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { memberSchema, type MemberFormValues, type MemberValues } from "@/auth/schemas";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import type { Employee } from "@/lib/employment";
import { fieldError } from "@/lib/form";
import { memberProfile, updateMember, type MemberInput } from "@/lib/members";
import { FormField } from "@/components/form-field";
import { MemberDetailsFields } from "@/components/member-dialog";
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
 * Every detail of a colleague who has not registered yet, the identification code
 * included (src/lib/members.ts). Once registered, their details are their own.
 * Needs the server. Opened from the employees page.
 */
export function MemberEditDialog({
  employee,
  onOpenChange,
  onSaved,
}: {
  employee: Employee | null;
  onOpenChange: (open: boolean) => void;
  onSaved: () => void;
}) {
  return (
    <Dialog open={!!employee} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        {/* Loaded again each time the dialog opens. */}
        {employee && <MemberEditContent employee={employee} onSaved={onSaved} />}
      </DialogContent>
    </Dialog>
  );
}

function MemberEditContent({ employee, onSaved }: { employee: Employee; onSaved: () => void }) {
  const { t } = useTranslation();
  const [profile, setProfile] = useState<MemberInput | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  useEffect(() => {
    memberProfile(employee.userId).then(setProfile, (e) => setError(toRustMessage(e)));
  }, [employee.userId]);

  return (
    <>
      <DialogHeader>
        <DialogTitle>{t("members.edit.title")}</DialogTitle>
        <DialogDescription>{t("members.edit.description", { name: employee.fullName })}</DialogDescription>
      </DialogHeader>
      {profile ? (
        <MemberEditForm userId={employee.userId} profile={profile} onSaved={onSaved} />
      ) : error ? (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      ) : (
        <p className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
          <LoaderCircleIcon className="size-4 animate-spin" />
          {t("members.edit.loading")}
        </p>
      )}
    </>
  );
}

function MemberEditForm({ userId, profile, onSaved }: { userId: string; profile: MemberInput; onSaved: () => void }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const form = useForm<MemberFormValues, unknown, MemberValues>({
    resolver: zodResolver(memberSchema),
    defaultValues: {
      fullName: profile.fullName,
      identityCode: profile.identity,
      phone: profile.phone,
      email: profile.email,
      birthDate: profile.birthDate,
      isDoctor: profile.isDoctor,
      medicalCode: profile.medicalCode,
    },
  });
  const {
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = form;

  // `values` are already checked and trimmed by the schema.
  async function submit(values: MemberValues) {
    setError(null);
    try {
      await updateMember(userId, {
        fullName: values.fullName,
        identity: values.identityCode,
        phone: values.phone,
        email: values.email,
        birthDate: values.birthDate ?? "",
        isDoctor: values.isDoctor,
        medicalCode: values.medicalCode,
      });
      onSaved();
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <FormField
        id="member-identity-code"
        label={t("setup.fields.identityCode")}
        hint={t("members.edit.identityHint")}
        error={fieldError(errors.identityCode)}
        maxLength={24}
        latin
        {...register("identityCode")}
      />
      <MemberDetailsFields form={form} />
      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <DialogFooter>
        <DialogClose asChild>
          <Button type="button" variant="outline" disabled={isSubmitting}>
            {t("workHours.dialog.cancel")}
          </Button>
        </DialogClose>
        <Button type="submit" disabled={isSubmitting}>
          {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
          {isSubmitting ? t("workHours.dialog.saving") : t("workHours.dialog.save")}
        </Button>
      </DialogFooter>
    </form>
  );
}
