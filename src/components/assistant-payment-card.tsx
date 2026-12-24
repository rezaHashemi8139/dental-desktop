import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Link } from "@tanstack/react-router";
import {
  ArrowUpRightIcon,
  CheckIcon,
  CircleCheckIcon,
  CircleHelpIcon,
  FileTextIcon,
  InfoIcon,
  ReceiptIcon,
  TriangleAlertIcon,
  Undo2Icon,
  XIcon,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { localIsoDate, useFormatDate } from "@/i18n/calendar";
import { currencyById, storedToInputText, useCurrency, useFormatIn, useFormatMoney, useMoneyInWords } from "@/i18n/currency";
import { translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import type { PaymentCardView } from "@/lib/assistant-chat";
import { PAYMENT_METHODS } from "@/lib/payments";
import { cn } from "@/lib/utils";
import { ActionRow, OnPhone, Patient, TIME, TitledCard, Undo, type CardActions } from "@/components/assistant-card-parts";
import { PaymentDialog } from "@/components/payment-dialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";

interface Props<Step extends PaymentCardView["step"]> {
  card: Extract<PaymentCardView, { step: Step }>;
  callId: string;
  /** null while the phone has the conversation open. */
  actions: CardActions | null;
}

/** A patient's payment (spec-payment-doctor.md): nothing is recorded before a click on «ثبت دریافتی» or the form's save. */
export function PaymentCard({ card, callId, actions }: Props<PaymentCardView["step"]>) {
  const { t } = useTranslation();
  switch (card.step) {
    case "amount":
      return <WhichAmount card={card} callId={callId} actions={actions} />;
    case "confirm":
      return <Confirm card={card} callId={callId} actions={actions} />;
    case "form":
      return <InForm card={card} callId={callId} actions={actions} />;
    case "recorded":
      return <Recorded card={card} callId={callId} actions={actions} />;
    case "undone":
      return (
        <TitledCard tone="plain" icon={<Undo2Icon className="text-muted-foreground rtl:-scale-x-100" />} title={t("assistant.payment.undone")}>
          <Patient patient={card.patient} />
          <AmountBlock amount={card.amount} look="off" struck />
        </TitledCard>
      );
    case "cancelled":
      return (
        <TitledCard tone="plain" icon={<XIcon className="text-muted-foreground" />} title={t("assistant.payment.notRecorded")}>
          <Patient patient={card.patient} />
          {card.amount !== null && <AmountBlock amount={card.amount} look="off" />}
        </TitledCard>
      );
  }
}

/**
 * The amount in figures, in words and in the other unit (FR-103): a wrong number of zeros shows in the
 * words, a mixed-up unit in the last line. `unit`: shown in this unit instead of the setting's.
 */
function AmountLines({ amount, unit, struck, small }: { amount: number; unit?: "IRT" | "IRR"; struck?: boolean; small?: boolean }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const { currency: chosen } = useCurrency();
  const currency = unit && unit !== chosen.id ? currencyById(unit) : chosen;
  const other = currency.id === "IRT" ? currencyById("IRR") : currency.id === "IRR" ? currencyById("IRT") : null;
  const format = useFormatIn(currency);
  const formatOther = useFormatIn(other ?? currency);
  const words = useMoneyInWords(currency)(amount);
  return (
    <>
      <span className="flex flex-wrap items-baseline gap-x-2 leading-snug">
        <span
          className={cn(
            "font-bold tabular-nums",
            small ? "text-[clamp(1.25rem,5.5cqi,1.625rem)]" : "text-[clamp(1.5rem,7cqi,2rem)]",
            struck && "line-through decoration-2",
          )}
        >
          {currency.named ? storedToInputText(amount, currency, language.code) : format(amount)}
        </span>
        {currency.named && (
          <span className={cn("font-semibold", small ? "text-[15px]" : "text-[17px]")}>{t(`currency.${currency.id as "IRR" | "IRT"}`)}</span>
        )}
      </span>
      <span className="flex flex-wrap items-baseline gap-x-4 leading-relaxed">
        {words && <span className={cn("font-semibold", small ? "text-[15px]" : "text-base")}>{words}</span>}
        {other && <span className="text-[13px] tabular-nums opacity-80">{t("assistant.payment.equals", { amount: formatOther(amount) })}</span>}
      </span>
    </>
  );
}

const AMOUNT_LOOK = { waiting: "bg-primary/10", done: "bg-emerald-500/10", off: "bg-muted text-muted-foreground" };

function AmountBlock({ amount, look, label, struck }: { amount: number; look: keyof typeof AMOUNT_LOOK; label?: string; struck?: boolean }) {
  return (
    <div data-read-first className={cn("flex flex-col rounded-lg px-3 pt-1.5 pb-2 group-data-tight/card:py-1", AMOUNT_LOOK[look])}>
      {label && <span className="text-xs opacity-80">{label}</span>}
      <AmountLines amount={amount} struck={struck} />
    </div>
  );
}

function Warning({ children }: { children: ReactNode }) {
  return (
    <div
      data-read-first
      className="flex items-start gap-2 rounded-lg border border-s-4 border-amber-500/60 border-s-amber-500 bg-amber-50 px-2.5 py-2 text-[13px] leading-relaxed text-amber-900 group-data-tight/card:py-1.5 dark:bg-amber-950/40 dark:text-amber-200"
    >
      <TriangleAlertIcon className="mt-1 size-3.5 shrink-0" aria-hidden />
      <div className="flex min-w-0 flex-1 flex-col gap-1">{children}</div>
    </div>
  );
}

function Facts({ rows, children }: { rows: [label: string, value: string][]; children?: ReactNode }) {
  return (
    <div className="flex flex-wrap gap-x-6 gap-y-0.5">
      <dl className="contents">
        {rows.map(([label, value]) => (
          <div key={label}>
            <dt className="text-xs text-muted-foreground">{label}</dt>
            <dd className="font-medium tabular-nums">{value}</dd>
          </div>
        ))}
      </dl>
      {children}
    </div>
  );
}

/** FR-104: the app does not guess; the picked amount comes back as a card to confirm. */
function WhichAmount({ card, actions }: Props<"amount">) {
  const { t } = useTranslation();
  const busy = !actions || actions.busy || actions.blocked;
  return (
    <TitledCard tone="pending" icon={<CircleHelpIcon className="text-primary" />} title={t("assistant.payment.whichAmount")}>
      <Patient patient={card.patient} />
      {!actions ? (
        <OnPhone />
      ) : (
        <>
          <ul className="flex flex-col gap-1.5">
            {card.options.map((option) => (
              <li key={option.token}>
                <button
                  type="button"
                  disabled={busy}
                  className="flex w-full flex-col rounded-lg border border-foreground/20 px-3 pt-1.5 pb-2 text-start outline-none hover:border-primary/55 hover:bg-muted focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50"
                  onClick={() => void actions.decide(option.token, true)}
                >
                  <AmountLines amount={option.amount} unit={option.unit} small />
                </button>
              </li>
            ))}
          </ul>
          <Button size="sm" variant="ghost" className="self-start" disabled={busy} onClick={() => void actions.decide(card.noneToken, true)}>
            {t("assistant.cards.chooser.none")}
          </Button>
        </>
      )}
    </TitledCard>
  );
}

function Confirm({ card, actions }: Props<"confirm">) {
  const { t } = useTranslation();
  const id = useId();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const [method, setMethod] = useState(card.method);
  const [advance, setAdvance] = useState(false);
  const [failure, setFailure] = useState<RustMessage | null>(null);
  const failureRef = useRef<HTMLDivElement>(null);
  // It can be below what is in sight of a tall card, and the clicked button was disabled meanwhile.
  useEffect(() => {
    if (failure) failureRef.current?.focus();
  }, [failure]);
  const busy = !actions || actions.busy || actions.blocked;
  const needsTick = card.excess > 0 && !advance;
  const after = card.debt - card.amount;

  async function record() {
    setFailure(null);
    setFailure((await actions?.pay(card.token, { method, advance })) ?? null);
  }

  return (
    <TitledCard tone="pending" icon={<ReceiptIcon className="text-primary" />} title={t("assistant.payment.title")}>
      <Patient patient={card.patient} />
      <AmountBlock amount={card.amount} look="waiting" />
      {card.changed && (
        <Warning>
          <p>{t("assistant.payment.changed")}</p>
        </Warning>
      )}
      {card.repeated && (
        <Warning>
          <p>{t("assistant.payment.repeated", { time: formatDate(card.repeated.at, TIME), name: card.repeated.recordedBy })}</p>
        </Warning>
      )}
      {card.excess > 0 && (
        <Warning>
          <p>{t("visitCloseout.pay.over", { extra: formatMoney(card.excess) })}</p>
          <label className="flex items-start gap-2 text-sm font-medium text-foreground">
            <Checkbox className="mt-1 bg-background" checked={advance} disabled={busy} onCheckedChange={(checked) => setAdvance(checked === true)} />
            {t("visitCloseout.pay.advance")}
          </label>
          {/* Keeps its place once it is met, so nothing moves under the pointer. */}
          <p id={`${id}-tick`} className={cn(!needsTick && "invisible")}>
            {t("visitCloseout.pay.advanceRequired")}
          </p>
        </Warning>
      )}
      <fieldset className="min-w-0" disabled={busy}>
        <legend className="mb-1 text-[13px] font-medium">{t("payments.fields.method")}</legend>
        <div className="flex flex-wrap gap-1.5">
          {PAYMENT_METHODS.map((option) => (
            <label
              key={option}
              className="inline-flex min-h-7.5 cursor-pointer items-center gap-1.5 rounded-lg border border-foreground/20 ps-1.5 pe-2 text-[13px] hover:bg-muted has-checked:border-primary has-checked:bg-primary/10 has-checked:ring-1 has-checked:ring-primary has-checked:ring-inset has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-ring"
            >
              <input
                type="radio"
                name={`${id}-method`}
                value={option}
                checked={method === option}
                onChange={() => setMethod(option)}
                className="size-3.5 shrink-0 appearance-none rounded-full border-[1.5px] border-foreground/55 bg-background outline-none checked:border-[4.5px] checked:border-primary"
              />
              {t(`payments.methods.${option}`)}
            </label>
          ))}
        </div>
      </fieldset>
      <Facts
        rows={[
          [t("payments.fields.paidOn"), t("dateField.today")],
          card.debt < 0
            ? [t("visitCloseout.bill.creditBefore"), formatMoney(-card.debt)]
            : [t("visitCloseout.bill.debtBefore"), formatMoney(card.debt)],
          after < 0
            ? [t("visitCloseout.bill.credit"), formatMoney(-after)]
            : [t("visitCloseout.bill.remaining"), formatMoney(after)],
        ]}
      >
        <p className="flex-[1_1_6.5rem] self-end text-xs text-muted-foreground">{t("assistant.payment.thisComputer")}</p>
      </Facts>
      {failure && (
        <div ref={failureRef} role="alert" tabIndex={-1} className="text-destructive outline-none">
          <p className="font-medium">{t("assistant.payment.notRecorded")}</p>
          <p>{translateMessage(failure)}</p>
        </div>
      )}
      {!actions ? (
        <OnPhone />
      ) : (
        <ActionRow>
          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              variant={card.repeated ? "outline" : "default"}
              disabled={busy || !method || needsTick}
              aria-describedby={[!method && `${id}-method`, needsTick && `${id}-tick`].filter(Boolean).join(" ") || undefined}
              onClick={() => void record()}
            >
              <CheckIcon />
              {card.repeated ? t("assistant.payment.recordAnyway") : t("assistant.payment.record")}
            </Button>
            <Button size="sm" variant="outline" disabled={busy} onClick={() => void actions.payInForm(card.token, method)}>
              {t("assistant.payment.editInForm")}
            </Button>
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => void actions.decide(card.token, false)}>
              {t("assistant.cards.confirm.dismiss")}
            </Button>
          </div>
          {card.method === null && (
            <p
              id={`${id}-method`}
              className={cn("flex items-center gap-1.5 text-[13px] font-medium text-amber-800 dark:text-amber-300", method && "invisible")}
            >
              <InfoIcon className="size-3.5 shrink-0" aria-hidden />
              {t("assistant.payment.methodMissing")}
            </p>
          )}
        </ActionRow>
      )}
    </TitledCard>
  );
}

/** FR-113: only the payment form can record it. After «تغییر در فرم» the form is open at once. */
function InForm({ card, callId, actions }: Props<"form">) {
  const { t } = useTranslation();
  const openRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(card.reason === "edit" && actions !== null);
  const refund = card.reason === "refund";
  const { patient } = card;
  return (
    <TitledCard
      tone="pending"
      icon={refund ? <ArrowUpRightIcon className="text-primary" /> : <ReceiptIcon className="text-primary" />}
      title={refund ? t("payments.dialog.refundTitle") : t("payments.dialog.addTitle")}
    >
      <Patient patient={patient} />
      {card.amount !== null && (
        <AmountBlock amount={card.amount} look="waiting" label={refund ? t("payments.fields.refundAmount") : undefined} />
      )}
      {card.method && <Facts rows={[[t("payments.fields.method"), t(`payments.methods.${card.method}`)]]} />}
      <p>{card.reason === "photo" ? t("assistant.payment.formOnlyPhoto") : t("assistant.payment.formOnly")}</p>
      {!actions ? (
        <OnPhone />
      ) : (
        <>
          <ActionRow>
            <div className="flex flex-wrap gap-2">
              <Button ref={openRef} size="sm" onClick={() => setOpen(true)}>
                <FileTextIcon />
                {t("assistant.payment.openForm")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => actions.replace(callId, { type: "payment", step: "cancelled", patient, amount: card.amount })}
              >
                {t("assistant.cards.confirm.dismiss")}
              </Button>
            </div>
          </ActionRow>
          <PaymentDialog
            open={open}
            onOpenChange={setOpen}
            patientId={patient.id}
            patientName={`${patient.firstName} ${patient.lastName}`}
            kind={refund ? "refund" : "payment"}
            start={{
              amount: card.amount,
              method: card.method,
              focus: card.reason === "otherDay" ? "date" : card.reason === "discount" ? "discount" : "amount",
            }}
            onSaved={({ kind, amount, method, paidAt }) =>
              actions.replace(callId, {
                type: "payment",
                step: "recorded",
                patient,
                kind,
                amount,
                method,
                paidAt,
                undoToken: null,
                undoUntil: null,
              })
            }
            onRestoreFocus={() => openRef.current?.focus()}
          />
        </>
      )}
    </TitledCard>
  );
}

function Recorded({ card, actions }: Props<"recorded">) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const session = useSession();
  const { undoToken, undoUntil } = card;
  return (
    <TitledCard
      tone="done"
      icon={<CircleCheckIcon className="text-emerald-700 dark:text-emerald-400" />}
      title={card.kind === "refund" ? t("assistant.payment.refundRecorded") : t("assistant.payment.recorded")}
    >
      <Patient patient={card.patient} />
      <AmountBlock amount={card.amount} look="done" />
      <Facts
        rows={[
          [t("payments.fields.method"), t(`payments.methods.${card.method}`)],
          [
            card.kind === "refund" ? t("payments.fields.refundedOn") : t("payments.fields.paidOn"),
            localIsoDate(card.paidAt) === localIsoDate(Date.now())
              ? t("assistant.payment.todayAt", { time: formatDate(card.paidAt, TIME) })
              : formatDate(card.paidAt, { dateStyle: "medium", ...TIME }),
          ],
        ]}
      />
      <div className="flex flex-wrap items-center gap-2">
        {actions && undoToken && undoUntil !== null && (
          <Undo
            until={undoUntil}
            busy={actions.busy}
            over={t("assistant.payment.undoOver")}
            onUndo={() => void actions.undo(undoToken)}
          />
        )}
        {can(session, "finance.view") && (
          <Button asChild size="sm" variant="outline">
            <Link to="/patients/$patientId/finance" params={{ patientId: card.patient.id }}>
              <FileTextIcon />
              {t("patients.records.finance.title")}
            </Link>
          </Button>
        )}
      </div>
    </TitledCard>
  );
}
