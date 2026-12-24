import { useEffect, useState, type MouseEvent } from "react";
import { Controller, useFormContext, useWatch } from "react-hook-form";
import { CheckIcon, CopyIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { TransferValues } from "@/auth/schemas";
import { useFormatDate } from "@/i18n/calendar";
import { MAX_PAYMENT_AGE_DAYS, type PaymentAccount } from "@/lib/billing";
import { fieldError } from "@/lib/form";
import { cn } from "@/lib/utils";
import { FormField } from "@/components/form-field";
import { SelectField } from "@/components/select-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";

/** The transfer's form values before anything is typed. */
export function transferDefaults(accounts: PaymentAccount[]): TransferValues {
  return {
    accountId: accounts.length === 1 ? accounts[0].id : "",
    method: "cardToCard",
    reference: "",
    daysAgo: "0",
    payerCardLast4: "",
  };
}

/**
 * Where to transfer the money, and the transfer the owner made. For a form with `TransferValues`
 * in a FormProvider: buying a plan (purchase-dialog.tsx) and topping up (ai-top-up-dialog.tsx).
 */
export function TransferFields({ accounts }: { accounts: PaymentAccount[] }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const {
    register,
    control,
    setValue,
    formState: { errors },
  } = useFormContext<TransferValues>();
  const method = useWatch({ control, name: "method" });
  const accountId = useWatch({ control, name: "accountId" });
  const account = accounts.find((a) => a.id === accountId);

  // An account with only an IBAN takes bank transfers only, and one with only a card number card to card only.
  useEffect(() => {
    if (!account) return;
    if (!account.cardNumber && method === "cardToCard") setValue("method", "bankTransfer");
    if (!account.iban && method === "bankTransfer") setValue("method", "cardToCard");
  }, [account, method, setValue]);

  const now = Date.now();
  const days = Array.from({ length: MAX_PAYMENT_AGE_DAYS }, (_, n) => ({
    value: String(n),
    label:
      n === 0
        ? t("billing.purchase.today")
        : n === 1
          ? t("billing.purchase.yesterday")
          : formatDate(now - n * 86_400_000, { dateStyle: "full" }),
  }));

  return (
    <>
      <div className="flex flex-col gap-2">
        <p className="text-sm font-medium">{t("billing.purchase.payTo")}</p>
        {accounts.length === 0 ? (
          <Alert variant="destructive">
            <AlertDescription>{t("billing.purchase.noAccounts")}</AlertDescription>
          </Alert>
        ) : (
          <div role="radiogroup" aria-label={t("billing.purchase.payTo")} className="flex flex-col gap-2">
            {accounts.map((option) => (
              <AccountOption
                key={option.id}
                account={option}
                checked={option.id === accountId}
                onSelect={() => setValue("accountId", option.id, { shouldValidate: !!errors.accountId })}
              />
            ))}
          </div>
        )}
        {errors.accountId && <p className="text-xs text-destructive">{fieldError(errors.accountId)}</p>}
      </div>

      <div className="flex flex-col gap-2">
        <p className="text-sm font-medium">{t("billing.purchase.method")}</p>
        <Tabs
          value={method}
          onValueChange={(value) =>
            value === "cardToCard" || value === "bankTransfer" ? setValue("method", value) : undefined
          }
        >
          <TabsList className="w-full">
            <TabsTrigger value="cardToCard" disabled={!!account && !account.cardNumber}>
              {t("billing.methods.cardToCard")}
            </TabsTrigger>
            <TabsTrigger value="bankTransfer" disabled={!!account && !account.iban}>
              {t("billing.methods.bankTransfer")}
            </TabsTrigger>
          </TabsList>
        </Tabs>
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <FormField
          id="payment-reference"
          label={t("billing.fields.reference")}
          hint={t("billing.hints.reference")}
          error={fieldError(errors.reference)}
          maxLength={40}
          latin
          {...register("reference")}
        />
        <Controller
          control={control}
          name="daysAgo"
          render={({ field }) => (
            <SelectField
              id="payment-day"
              label={t("billing.fields.paidOn")}
              placeholder=""
              error={null}
              options={days}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
        {method === "cardToCard" && (
          <FormField
            id="payment-card-last4"
            label={t("billing.fields.cardLast4")}
            hint={t("billing.hints.cardLast4")}
            error={fieldError(errors.payerCardLast4)}
            inputMode="numeric"
            maxLength={4}
            latin
            {...register("payerCardLast4")}
          />
        )}
      </div>
    </>
  );
}

/** Groups a card number in fours, as printed on cards. */
function formatCardNumber(cardNumber: string): string {
  return cardNumber.replace(/(\d{4})(?=\d)/g, "$1 ");
}

function AccountOption({
  account,
  checked,
  onSelect,
}: {
  account: PaymentAccount;
  checked: boolean;
  onSelect: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div
      role="radio"
      aria-checked={checked}
      tabIndex={0}
      onClick={onSelect}
      onKeyDown={(e) => {
        if (e.key === " " || e.key === "Enter") {
          e.preventDefault();
          onSelect();
        }
      }}
      className={cn(
        "flex cursor-pointer flex-col gap-1 rounded-lg border p-3 text-sm transition-colors outline-none",
        "focus-visible:border-ring focus-visible:ring-3 focus-visible:ring-ring/50",
        checked ? "border-primary bg-accent" : "hover:bg-accent/50",
      )}
    >
      <span className="font-medium">
        {account.bankName} · {account.holderName}
      </span>
      {account.cardNumber && (
        <CopyLine label={t("billing.accounts.card")} value={account.cardNumber} shown={formatCardNumber(account.cardNumber)} />
      )}
      {account.iban && <CopyLine label={t("billing.accounts.iban")} value={account.iban} shown={account.iban} />}
    </div>
  );
}

/** A number to transfer to, with a button that copies it. */
function CopyLine({ label, value, shown }: { label: string; value: string; shown: string }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  async function copy(e: MouseEvent) {
    // Copying does not pick the account.
    e.stopPropagation();
    try {
      await navigator.clipboard.writeText(value);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch (error) {
      console.warn("Could not copy:", error);
    }
  }

  return (
    <span className="flex items-center gap-2 text-muted-foreground">
      <span>{label}</span>
      <bdi dir="ltr" className="font-mono text-foreground">
        {shown}
      </bdi>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        className="size-6"
        onClick={copy}
        aria-label={t("billing.accounts.copy")}
      >
        {copied ? <CheckIcon /> : <CopyIcon />}
      </Button>
    </span>
  );
}
