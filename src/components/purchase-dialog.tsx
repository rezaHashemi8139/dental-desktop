import { useEffect, useState, type FormEvent } from "react";
import { FormProvider, useForm, useWatch } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { paymentSchema, type PaymentValues } from "@/auth/schemas";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatRials } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import {
  activateFree,
  createPayment,
  quotePayment,
  transferInput,
  type Payment,
  type PaymentAccount,
  type Plan,
  type PurchaseMode,
  type Quote,
  useFormatPrice,
} from "@/lib/billing";
import { transferDefaults, TransferFields } from "@/components/transfer-fields";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";

interface PurchaseDialogProps {
  /** The plan being bought; the dialog is open while it is set. */
  plan: Plan | null;
  accounts: PaymentAccount[];
  /** Upgrading at once is possible: a subscription is in force and none is queued after it. */
  canUpgradeNow: boolean;
  onClose: () => void;
  onCreated: (payment: Payment) => void;
}

/**
 * Buying a plan: the owner sees what to pay and where, transfers the money
 * themselves, then reports the transfer here; an administrator approves it.
 * With nothing to pay (a free plan, or an upgrade the credit covers) there is no
 * transfer: one press activates it. Opened from the subscription page
 * (src/pages/subscription-page.tsx).
 */
export function PurchaseDialog({ plan, accounts, canUpgradeNow, onClose, onCreated }: PurchaseDialogProps) {
  return (
    <Dialog open={!!plan} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {/* A new form for each plan; it has the header, which depends on whether there is anything to pay. */}
        {plan && (
          <PurchaseForm
            key={plan.id}
            plan={plan}
            accounts={accounts}
            canUpgradeNow={canUpgradeNow}
            onCreated={onCreated}
            onCancel={onClose}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

interface PurchaseFormProps {
  plan: Plan;
  accounts: PaymentAccount[];
  canUpgradeNow: boolean;
  onCreated: (payment: Payment) => void;
  onCancel: () => void;
}

function PurchaseForm({ plan, accounts, canUpgradeNow, onCreated, onCancel }: PurchaseFormProps) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const form = useForm<PaymentValues>({
    resolver: zodResolver(paymentSchema),
    defaultValues: { ...transferDefaults(accounts), mode: "extend" },
  });
  const { handleSubmit, control, setValue } = form;
  const { isSubmitting } = form.formState;
  const mode = useWatch({ control, name: "mode" });
  const { quote, error: quoteError } = useQuote(plan.id, mode);
  // Nothing to pay (a free plan, or an upgrade the credit covers): no transfer, active at once.
  // Until the quote is in, a free plan is taken to stay free, so its transfer fields never flash up.
  const free = quote ? quote.amountRials === 0 : plan.priceRials === 0;
  const [activating, setActivating] = useState(false);
  const working = isSubmitting || activating;

  async function submit(values: PaymentValues) {
    setError(null);
    try {
      onCreated(await createPayment({ planId: plan.id, mode: values.mode, ...transferInput(values) }));
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  // Not through the form's checks: there are no transfer fields to fill in.
  async function activate(e: FormEvent) {
    e.preventDefault();
    setError(null);
    setActivating(true);
    try {
      onCreated(await activateFree(plan.id, mode));
    } catch (failure) {
      setError(toRustMessage(failure));
      setActivating(false);
    }
  }

  return (
    <FormProvider {...form}>
      <DialogHeader>
        <DialogTitle>{t(free ? "billing.purchase.freeTitle" : "billing.purchase.title", { plan: plan.name })}</DialogTitle>
        <DialogDescription>{t(free ? "billing.purchase.freeDescription" : "billing.purchase.description")}</DialogDescription>
      </DialogHeader>
      <form className="flex flex-col gap-5" onSubmit={free ? activate : handleSubmit(submit)} noValidate>
        {canUpgradeNow && (
          <div className="flex flex-col gap-2">
            <p className="text-sm font-medium">{t("billing.purchase.when")}</p>
            <Tabs
              value={mode}
              onValueChange={(value) => value === "extend" || value === "upgradeNow" ? setValue("mode", value) : undefined}
            >
              <TabsList className="w-full">
                <TabsTrigger value="extend">{t("billing.modes.extend")}</TabsTrigger>
                <TabsTrigger value="upgradeNow">{t("billing.modes.upgradeNow")}</TabsTrigger>
              </TabsList>
            </Tabs>
            <p className="text-xs text-muted-foreground">
              {t(mode === "upgradeNow" ? "billing.modes.upgradeNowHint" : "billing.modes.extendHint")}
            </p>
          </div>
        )}

        <QuoteSummary quote={quote} error={quoteError} />

        {!free && <TransferFields accounts={accounts} />}

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}

        <DialogFooter>
          <Button type="button" variant="outline" onClick={onCancel} disabled={working}>
            {t("billing.purchase.cancel")}
          </Button>
          <Button type="submit" disabled={working || !quote || (!free && accounts.length === 0)}>
            {working && <LoaderCircleIcon className="animate-spin" />}
            {free
              ? t(working ? "billing.purchase.activating" : "billing.purchase.activate")
              : t(working ? "billing.purchase.working" : "billing.purchase.submit")}
          </Button>
        </DialogFooter>
      </form>
    </FormProvider>
  );
}

/** What buying the plan in `mode` costs, from the server; asked again when the mode changes. */
function useQuote(planId: string, mode: PurchaseMode): { quote: Quote | null; error: RustMessage | null } {
  const [quote, setQuote] = useState<Quote | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  useEffect(() => {
    let current = true;
    setQuote(null);
    setError(null);
    quotePayment(planId, mode).then(
      (next) => current && setQuote(next),
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [planId, mode]);

  return { quote, error };
}

/** What to pay and the period bought. */
function QuoteSummary({ quote, error }: { quote: Quote | null; error: RustMessage | null }) {
  const { t } = useTranslation();
  const formatRials = useFormatRials();
  const formatPrice = useFormatPrice();
  const formatDate = useFormatDate();

  if (error) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }
  if (!quote) {
    return (
      <p className="flex items-center gap-2 text-sm text-muted-foreground">
        <LoaderCircleIcon className="size-4 animate-spin" />
        {t("billing.purchase.quoting")}
      </p>
    );
  }
  return (
    <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 rounded-lg border p-3 text-sm">
      <dt className="text-muted-foreground">{t("billing.purchase.price")}</dt>
      <dd>{formatPrice(quote.priceRials)}</dd>
      {quote.creditRials > 0 && (
        <>
          <dt className="text-muted-foreground">{t("billing.purchase.credit")}</dt>
          <dd>{formatRials(quote.creditRials)}</dd>
        </>
      )}
      <dt className="font-medium">{t("billing.purchase.amount")}</dt>
      <dd className="font-semibold">{formatPrice(quote.amountRials)}</dd>
      <dt className="text-muted-foreground">{t("billing.purchase.period")}</dt>
      <dd>
        {t("billing.period", { from: formatDate(quote.startsAt * 1000), to: formatDate(quote.endsAt * 1000) })}
      </dd>
    </dl>
  );
}
