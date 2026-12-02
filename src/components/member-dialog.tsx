import { useRef, useState, type FormEvent } from "react";
import { Controller, useForm, useWatch } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { CircleCheckIcon, CloudOffIcon, LoaderCircleIcon, UserCheckIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { memberSchema, type MemberValues } from "@/auth/schemas";
import { useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import { addFoundMember, createMember, findMember, type AddedMember, type FoundMember } from "@/lib/members";
import { FormField } from "@/components/form-field";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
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
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/**
 * Lookup outcomes that are not shown: no server, or a code still being typed
 * (the field shows its own error), are normal while filling in the form.
 */
const QUIET_LOOKUP_ERRORS = new Set([
  "members.errors.needsServer",
  "auth.errors.serverUnreachable",
  "errors.network",
  "person.errors.invalidIdentityCode",
]);

/** Roughly how Rust reads a code (person::normalize): enough to tell codes apart here. */
function lookupKey(code: string): string {
  return code.replace(/[\s-]/g, "").toUpperCase();
}

/**
 * Adds a user to the clinic, starting from their identification code. Online, the
 * code is looked up on the server: a person who already has an account is just
 * given access to this clinic. Otherwise an account is made (only this person's own
 * details go to the server) with a temporary password they change at their first
 * login. Without the server, the user waits on this computer until a sync sends
 * them. Clinic admins only. Opened from Settings and the work hours page.
 */
export function MemberDialog({
  open,
  onOpenChange,
  onCreated,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (member: AddedMember) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-md">
        {/* A new form each time the dialog opens. */}
        {open && <MemberForm onCreated={onCreated} />}
      </DialogContent>
    </Dialog>
  );
}

function MemberForm({ onCreated }: { onCreated: (member: AddedMember) => void }) {
  const { t } = useTranslation();
  const online = !!useSession()?.online;
  const [error, setError] = useState<RustMessage | null>(null);
  // Shown once added, with what to tell the new user; no password for an account found by its code.
  const [added, setAdded] = useState<{ member: AddedMember; temporaryPassword: string | null } | null>(null);
  // The account the server has for the code `key`.
  const [found, setFound] = useState<{ key: string; member: FoundMember } | null>(null);
  const [lookingUp, setLookingUp] = useState(false);
  const [addingFound, setAddingFound] = useState(false);
  // The code last looked up: the server logs every lookup, so leaving the field
  // again with the same code does not repeat it.
  const lastLookup = useRef<string | null>(null);
  const {
    register,
    handleSubmit,
    control,
    getValues,
    formState: { errors, isSubmitting },
  } = useForm<MemberValues>({
    resolver: zodResolver(memberSchema),
    defaultValues: {
      fullName: "",
      identityCode: "",
      phone: "",
      email: "",
      username: "",
      temporaryPassword: "",
      isDoctor: false,
    },
  });
  // A found account counts only while its code is the one in the field.
  const identityKey = lookupKey(useWatch({ control, name: "identityCode" }));
  const existing = found?.key === identityKey ? found.member : null;
  const busy = isSubmitting || addingFound;

  // Run on leaving the code field, online only.
  async function lookUp() {
    const key = lookupKey(getValues("identityCode"));
    if (!online || key === "" || key === lastLookup.current) return;
    lastLookup.current = key;
    setError(null);
    setLookingUp(true);
    try {
      const member = await findMember(key);
      setFound(member && { key, member });
    } catch (e) {
      lastLookup.current = null; // try again next time
      const message = toRustMessage(e);
      if (!QUIET_LOOKUP_ERRORS.has(message.key)) setError(message);
    } finally {
      setLookingUp(false);
    }
  }

  function done(member: AddedMember, temporaryPassword: string | null) {
    setAdded({ member, temporaryPassword });
    onCreated(member);
  }

  // `values` are already checked and trimmed by the schema.
  async function submit(values: MemberValues) {
    setError(null);
    try {
      const member = await createMember({
        fullName: values.fullName,
        identity: values.identityCode,
        phone: values.phone,
        email: values.email,
        username: values.username,
        temporaryPassword: values.temporaryPassword,
        isDoctor: values.isDoctor,
      });
      done(member, values.temporaryPassword);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  async function addExisting(member: FoundMember) {
    setError(null);
    setAddingFound(true);
    try {
      done({ status: "created", ...(await addFoundMember(member.id)) }, null);
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setAddingFound(false);
    }
  }

  function onSubmit(event: FormEvent<HTMLFormElement>) {
    if (!existing) return handleSubmit(submit)(event);
    event.preventDefault();
    void addExisting(existing);
  }

  if (added) return <AddedMemberView {...added} />;

  return (
    <form className="flex flex-col gap-4" onSubmit={onSubmit} noValidate>
      <DialogHeader>
        <DialogTitle>{t("members.dialog.title")}</DialogTitle>
        <DialogDescription>{t("members.dialog.description")}</DialogDescription>
      </DialogHeader>

      <FormField
        id="member-identity-code"
        label={t("setup.fields.identityCode")}
        hint={lookingUp ? t("members.lookup.working") : t("members.hints.identityCode")}
        error={fieldError(errors.identityCode)}
        maxLength={24}
        autoFocus
        latin
        {...register("identityCode", { onBlur: () => void lookUp() })}
      />

      {existing ? (
        <Alert>
          <UserCheckIcon />
          <AlertTitle>{t("members.lookup.found")}</AlertTitle>
          <AlertDescription>
            {t("members.lookup.foundHint", { name: existing.fullName, username: existing.username })}
          </AlertDescription>
        </Alert>
      ) : (
        <>
          <FormField
            id="member-full-name"
            label={t("auth.fields.fullName")}
            error={fieldError(errors.fullName)}
            autoComplete="off"
            maxLength={100}
            {...register("fullName")}
          />
          <FormField
            id="member-phone"
            type="tel"
            label={t("setup.fields.ownerPhone")}
            error={fieldError(errors.phone)}
            autoComplete="off"
            maxLength={16}
            latin
            {...register("phone")}
          />
          <FormField
            id="member-email"
            type="email"
            label={t("setup.fields.ownerEmail")}
            error={fieldError(errors.email)}
            autoComplete="off"
            maxLength={254}
            latin
            {...register("email")}
          />
          <FormField
            id="member-username"
            label={t("auth.fields.username")}
            hint={t("auth.hints.username")}
            error={fieldError(errors.username)}
            autoComplete="off"
            maxLength={32}
            latin
            {...register("username")}
          />
          {/* Shown as typed: the admin passes it on to the new user. */}
          <FormField
            id="member-temporary-password"
            label={t("members.fields.temporaryPassword")}
            hint={t("members.hints.temporaryPassword")}
            error={fieldError(errors.temporaryPassword)}
            autoComplete="off"
            latin
            {...register("temporaryPassword")}
          />
          <Controller
            control={control}
            name="isDoctor"
            render={({ field }) => (
              <div className="flex items-start justify-between gap-4">
                <div className="flex flex-col gap-1">
                  <Label htmlFor="member-is-doctor">{t("members.doctor.label")}</Label>
                  <p className="text-xs text-muted-foreground">{t("members.doctor.hint")}</p>
                </div>
                <Switch id="member-is-doctor" ref={field.ref} checked={field.value} onCheckedChange={field.onChange} />
              </div>
            )}
          />
          {!online && (
            <Alert>
              <CloudOffIcon />
              <AlertDescription>{t("members.dialog.offlineHint")}</AlertDescription>
            </Alert>
          )}
        </>
      )}

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <DialogFooter>
        <DialogClose asChild>
          <Button type="button" variant="outline" disabled={busy}>
            {t("workHours.dialog.cancel")}
          </Button>
        </DialogClose>
        <Button type="submit" disabled={busy || lookingUp}>
          {busy && <LoaderCircleIcon className="animate-spin" />}
          {busy ? t("members.dialog.working") : existing ? t("members.dialog.addFound") : t("members.dialog.submit")}
        </Button>
      </DialogFooter>
    </form>
  );
}

/** What to tell the user just added: how they log in, or that they wait for a sync. */
function AddedMemberView({ member, temporaryPassword }: { member: AddedMember; temporaryPassword: string | null }) {
  const { t } = useTranslation();
  const newAccount = member.status === "queued" || member.created;
  return (
    <>
      <DialogHeader>
        <DialogTitle>{member.status === "queued" ? t("members.queued.title") : t("members.created.title")}</DialogTitle>
        <DialogDescription>{member.fullName}</DialogDescription>
      </DialogHeader>
      {member.status === "queued" ? (
        <Alert>
          <CloudOffIcon />
          <AlertTitle>{t("members.queued.heading")}</AlertTitle>
          <AlertDescription>{t("members.queued.hint")}</AlertDescription>
        </Alert>
      ) : (
        <Alert>
          <CircleCheckIcon />
          <AlertTitle>{member.created ? t("members.created.newAccount") : t("members.created.existingAccount")}</AlertTitle>
          <AlertDescription>
            {member.created
              ? t("members.created.newAccountHint")
              : temporaryPassword === null
                ? t("members.created.foundAccountHint", { username: member.username })
                : t("members.created.existingAccountHint", { username: member.username })}
          </AlertDescription>
        </Alert>
      )}
      {newAccount && temporaryPassword !== null && (
        <div className="flex flex-col gap-3">
          <FormField id="member-created-username" label={t("auth.fields.username")} value={member.username} readOnly latin />
          <FormField
            id="member-created-password"
            label={t("members.fields.temporaryPassword")}
            value={temporaryPassword}
            readOnly
            latin
          />
        </div>
      )}
      <DialogFooter>
        <DialogClose asChild>
          <Button type="button">{t("members.created.close")}</Button>
        </DialogClose>
      </DialogFooter>
    </>
  );
}
