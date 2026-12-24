import { useRef, useState } from "react";
import { CircleCheckIcon, FileTextIcon, UserPlusIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { AssistantCard } from "@/lib/assistant-chat";
import type { AddedMember } from "@/lib/members";
import { TitledCard } from "@/components/assistant-card-parts";
import { MemberDialog } from "@/components/member-dialog";
import { Button } from "@/components/ui/button";

/**
 * A new colleague (FR-115): the "add colleague" form opens at once with what the message said, and only
 * its own button adds anyone. The card stays, to open the form again.
 */
export function MemberFormCard({ card }: { card: Extract<AssistantCard, { type: "memberForm" }> }) {
  const { t } = useTranslation();
  const openRef = useRef<HTMLButtonElement>(null);
  const addedRef = useRef<HTMLParagraphElement>(null);
  const [open, setOpen] = useState(true);
  const [added, setAdded] = useState<AddedMember | null>(null);
  return (
    <TitledCard
      tone={added ? "done" : "pending"}
      icon={added ? <CircleCheckIcon className="text-emerald-700 dark:text-emerald-400" /> : <UserPlusIcon className="text-primary" />}
      title={!added ? t("members.dialog.title") : added.status === "queued" ? t("members.queued.title") : t("members.created.title")}
    >
      {added ? (
        <p ref={addedRef} tabIndex={-1} className="font-medium outline-none">
          {added.fullName}
        </p>
      ) : (
        <>
          <p className="flex flex-wrap items-baseline gap-x-2.5">
            {card.fullName && <span className="font-medium">{card.fullName}</span>}
            {card.doctor && <span className="text-muted-foreground">{t("members.doctor.label")}</span>}
            {card.medicalCode && (
              <span className="text-muted-foreground">
                {t("members.medicalCode.label")} <bdi dir="ltr">{card.medicalCode}</bdi>
              </span>
            )}
            {card.mobile && (
              <span className="text-muted-foreground">
                <bdi dir="ltr">{card.mobile}</bdi>
              </span>
            )}
          </p>
          <p>{t("assistant.memberForm.ready")}</p>
          <Button ref={openRef} size="sm" className="self-start" onClick={() => setOpen(true)}>
            <FileTextIcon />
            {t("assistant.payment.openForm")}
          </Button>
        </>
      )}
      <MemberDialog
        open={open}
        onOpenChange={setOpen}
        start={{ fullName: card.fullName, phone: card.mobile, isDoctor: card.doctor, medicalCode: card.medicalCode }}
        onCreated={setAdded}
        onRestoreFocus={() => (openRef.current ?? addedRef.current)?.focus()}
      />
    </TitledCard>
  );
}
