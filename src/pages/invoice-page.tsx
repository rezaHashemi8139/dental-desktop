import { useCallback, useState } from "react";
import { getRouteApi, Link, useNavigate } from "@tanstack/react-router";
import { ArrowRightIcon, BanIcon, BanknoteIcon, HistoryIcon, PencilIcon, Trash2Icon, WalletIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { useFormatDate } from "@/i18n/calendar";
import { useFormatMoney } from "@/i18n/currency";
import { useLanguage } from "@/i18n/use-language";
import {
  cancelInvoice,
  deleteInvoice,
  deleteInvoicePayment,
  invoiceDetails,
  type Invoice,
  type InvoiceDetails,
  type InvoiceLogEntry,
  type InvoicePayment,
} from "@/lib/invoices";
import { listLocalUsers } from "@/lib/patients";
import { ConfirmDialog, type ConfirmRequest } from "@/components/confirm-dialog";
import {
  canChangeExpense,
  EXPENSE_PAGE_CLASS,
  ExpensePageStatus,
  InvoiceStatusBadge,
  MoneyWords,
  MoneyTotals,
  OWED_CLASS,
  PAID_CLASS,
} from "@/components/expense-parts";
import { InvoiceDialog } from "@/components/invoice-dialog";
import { InvoicePaymentDialog } from "@/components/invoice-payment-dialog";
import { usePatientData, userNameIn } from "@/components/patient-parts";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

const invoiceRoute = getRouteApi("/app/expenses-section/expenses/invoices/$invoiceId");

/** What is open over the page. */
type Open = { kind: "edit" } | { kind: "payment"; payment?: InvoicePayment };

/**
 * /expenses/invoices/$invoiceId: one supplier's invoice: its items, its payments,
 * what is still owed, and every change made to it. Stored on this computer only.
 */
export function InvoicePage() {
  const { t } = useTranslation();
  const session = useSession();
  const navigate = useNavigate();
  const { language } = useLanguage();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  const { invoiceId } = invoiceRoute.useParams();
  const [open, setOpen] = useState<Open | null>(null);
  const [confirm, setConfirm] = useState<ConfirmRequest | null>(null);
  const { data, error, reload } = usePatientData(
    useCallback(async () => {
      const [details, users] = await Promise.all([invoiceDetails(invoiceId), listLocalUsers()]);
      return { details, users };
    }, [invoiceId]),
  );

  if (!session) return null;
  if (error || !data) return <ExpensePageStatus error={error} />;

  const { details, users } = data;
  const { invoice } = details;
  const number = invoice.number.toLocaleString(language.code);
  const canceled = invoice.status === "canceled";
  const canChange = (recordedBy: string) => canChangeExpense(session, recordedBy);
  const changeInvoice = !canceled && canChange(invoice.recordedBy);
  const close = () => setOpen(null);
  const changed = () => {
    close();
    setConfirm(null);
    void reload();
  };

  return (
    <div className={EXPENSE_PAGE_CLASS}>
      <Button asChild variant="ghost" size="sm" className="self-start">
        <Link to="/expenses/invoices">
          <ArrowRightIcon data-icon="inline-start" className="ltr:rotate-180" />
          {t("invoices.title")}
        </Link>
      </Button>

      <Card>
        <CardHeader>
          <div className="flex flex-wrap items-start gap-3">
            <div className="flex min-w-0 flex-1 flex-col gap-1.5">
              <CardTitle className="flex flex-wrap items-center gap-2 text-lg">
                {invoice.supplierName}
                <InvoiceStatusBadge status={invoice.status} />
              </CardTitle>
              <CardDescription>
                {t("payments.recordedBy", { name: userNameIn(users)(invoice.recordedBy) ?? t("treatments.unknown") })}
              </CardDescription>
            </div>
            <div className="flex flex-col items-end gap-2">
              <span className="text-base font-medium">{formatDate(invoice.issuedAt, { dateStyle: "medium" })}</span>
              <div className="flex flex-wrap justify-end gap-2">
                {changeInvoice && can(session, "suppliers.view") && (
                  <Button variant="outline" onClick={() => setOpen({ kind: "edit" })} data-guide={t("guide.invoice.edit")}>
                    <PencilIcon data-icon="inline-start" />
                    {t("payments.edit")}
                  </Button>
                )}
                {changeInvoice && (
                  <Button
                    variant="outline"
                    data-guide={t("guide.invoice.cancel")}
                    onClick={() =>
                      setConfirm({
                        title: t("invoices.cancelDialog.title", { number }),
                        description: t("invoices.cancelDialog.description"),
                        confirm: t("invoices.cancelDialog.confirm"),
                        action: () => cancelInvoice(invoice.id),
                      })
                    }
                  >
                    <BanIcon data-icon="inline-start" />
                    {t("invoices.cancel")}
                  </Button>
                )}
                {/* Its payments go with it: each must be the user's to delete too. */}
                {canChange(invoice.recordedBy) && details.payments.every((payment) => canChange(payment.recordedBy)) && (
                  <Button
                    variant="destructive"
                    data-guide={t("guide.invoice.delete")}
                    onClick={() =>
                      setConfirm({
                        title: t("invoices.deleteDialog.title", { number }),
                        description: t(
                          details.payments.length ? "invoices.deleteDialog.withPayments" : "invoices.deleteDialog.description",
                        ),
                        confirm: t("payments.deleteDialog.confirm"),
                        action: async () => {
                          await deleteInvoice(invoice.id);
                          await navigate({ to: "/expenses/invoices" });
                        },
                      })
                    }
                  >
                    <Trash2Icon data-icon="inline-start" />
                    {t("payments.delete")}
                  </Button>
                )}
              </div>
            </div>
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <InvoiceTotals invoice={invoice} />
          <ItemsTable details={details} />
          {invoice.notes && <p className="text-sm whitespace-pre-wrap text-muted-foreground">{invoice.notes}</p>}
        </CardContent>
      </Card>

      <PaymentsCard
        details={details}
        userName={userNameIn(users)}
        canAdd={!canceled && invoice.remaining > 0 && can(session, "expenses.record")}
        canChange={(payment) => canChange(payment.recordedBy)}
        onAdd={() => setOpen({ kind: "payment" })}
        onEdit={(payment) => setOpen({ kind: "payment", payment })}
        onDelete={(payment) =>
          setConfirm({
            title: t("invoices.payment.deleteTitle"),
            description: t("payments.deleteDialog.description", {
              amount: formatMoney(payment.amount),
              date: formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" }),
            }),
            confirm: t("payments.deleteDialog.confirm"),
            action: () => deleteInvoicePayment(payment.id),
          })
        }
      />

      <LogCard log={details.log} userName={userNameIn(users)} />

      <InvoiceDialog
        open={open?.kind === "edit"}
        onOpenChange={(next) => !next && close()}
        invoice={details}
        onSaved={changed}
      />
      <InvoicePaymentDialog
        open={open?.kind === "payment"}
        onOpenChange={(next) => !next && close()}
        invoice={invoice}
        payment={open?.kind === "payment" ? open.payment : undefined}
        onSaved={changed}
      />
      <ConfirmDialog request={confirm} onClose={() => setConfirm(null)} onDone={changed} />
    </div>
  );
}

function InvoiceTotals({ invoice }: { invoice: Invoice }) {
  const { t } = useTranslation();
  const remaining = invoice.status === "canceled" ? 0 : invoice.remaining;
  return (
    <MoneyTotals
      words
      guide={t("guide.invoice.totals")}
      totals={[
        ...(invoice.discount > 0
          ? [
              { label: t("invoices.totals.subtotal"), value: invoice.subtotal },
              { label: t("invoices.totals.discount"), value: invoice.discount },
            ]
          : []),
        { label: t("invoices.totals.total"), value: invoice.total },
        { label: t("invoices.totals.paid"), value: invoice.paid, className: PAID_CLASS },
        remaining < 0
          ? { label: t("invoices.totals.overpaid"), value: -remaining, className: PAID_CLASS }
          : { label: t("invoices.totals.remaining"), value: remaining, className: remaining > 0 ? OWED_CLASS : undefined },
      ]}
    />
  );
}

function ItemsTable({ details }: { details: InvoiceDetails }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  return (
    <div className="overflow-x-auto rounded-lg border" data-guide={t("guide.invoice.items")} data-guide-title={t("guide.titles.items")}>
      <table className="w-full text-sm">
        <thead>
          <tr className="border-b bg-muted/50 text-xs text-muted-foreground">
            <th className="px-3 py-2 text-start font-normal">{t("invoices.items.name")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("invoices.items.quantity")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("invoices.items.unitPrice")}</th>
            <th className="px-3 py-2 text-end font-normal">{t("invoices.items.total")}</th>
          </tr>
        </thead>
        <tbody className="divide-y">
          {details.items.map((item) => (
            <tr key={item.id}>
              <td className="px-3 py-2">{item.name}</td>
              <td className="px-3 py-2 text-end whitespace-nowrap tabular-nums">
                {item.quantity.toLocaleString(language.code)} {item.unit}
              </td>
              <td className="px-3 py-2 text-end whitespace-nowrap tabular-nums">
                {formatMoney(item.unitPrice)}
                <MoneyWords value={item.unitPrice} />
              </td>
              <td className="px-3 py-2 text-end whitespace-nowrap tabular-nums">
                {formatMoney(item.total)}
                <MoneyWords value={item.total} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function PaymentsCard({
  details,
  userName,
  canAdd,
  canChange,
  onAdd,
  onEdit,
  onDelete,
}: {
  details: InvoiceDetails;
  userName: (id: string | null) => string | null;
  canAdd: boolean;
  canChange: (payment: InvoicePayment) => boolean;
  onAdd: () => void;
  onEdit: (payment: InvoicePayment) => void;
  onDelete: (payment: InvoicePayment) => void;
}) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  const formatMoney = useFormatMoney();
  return (
    <Card data-guide={t("guide.invoice.payments")} data-guide-title={t("invoices.payment.title")}>
      <CardHeader>
        <div className="flex flex-wrap items-center gap-3">
          <CardTitle className="flex flex-1 items-center gap-2">
            <WalletIcon className="size-4 text-muted-foreground" />
            {t("invoices.payment.title")}
          </CardTitle>
          {canAdd && (
            <Button onClick={onAdd} data-guide={t("guide.invoice.pay")}>
              <BanknoteIcon data-icon="inline-start" />
              {t("invoices.payment.add")}
            </Button>
          )}
        </div>
      </CardHeader>
      <CardContent>
        {details.payments.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t("invoices.payment.empty")}</p>
        ) : (
          <ul className="flex flex-col divide-y rounded-lg border">
            {details.payments.map((payment) => {
              const allowed = canChange(payment);
              return (
                <li key={payment.id} className="flex items-start gap-3 p-3 text-sm">
                  <div className="flex min-w-0 flex-1 flex-col gap-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold tabular-nums">{formatMoney(payment.amount)}</span>
                      <Badge variant="secondary">{t(`payments.methods.${payment.method}`)}</Badge>
                    </div>
                    <MoneyWords value={payment.amount} />
                    <div className="text-xs text-muted-foreground">
                      {formatDate(payment.paidAt, { dateStyle: "medium", timeStyle: "short" })}
                      {" · "}
                      {t("payments.recordedBy", { name: userName(payment.recordedBy) ?? t("treatments.unknown") })}
                    </div>
                    {payment.reference && (
                      <div className="text-xs text-muted-foreground">
                        {t("payments.fields.reference")}:{" "}
                        <span dir="ltr" className="font-mono">
                          {payment.reference}
                        </span>
                      </div>
                    )}
                    {payment.notes && <p className="text-xs whitespace-pre-wrap text-muted-foreground">{payment.notes}</p>}
                  </div>
                  {allowed && (
                    <>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={t("payments.edit")}
                        title={t("payments.edit")}
                        onClick={() => onEdit(payment)}
                      >
                        <PencilIcon />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        className="text-destructive"
                        aria-label={t("payments.delete")}
                        title={t("payments.delete")}
                        onClick={() => onDelete(payment)}
                      >
                        <Trash2Icon />
                      </Button>
                    </>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

/** Every change made to the invoice and its payments, newest first. */
function LogCard({ log, userName }: { log: InvoiceLogEntry[]; userName: (id: string | null) => string | null }) {
  const { t } = useTranslation();
  const formatDate = useFormatDate();
  return (
    <Card data-guide={t("guide.invoice.log")} data-guide-title={t("invoices.log.title")}>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <HistoryIcon className="size-4 text-muted-foreground" />
          {t("invoices.log.title")}
        </CardTitle>
      </CardHeader>
      <CardContent>
        <ul className="flex flex-col gap-2 text-sm">
          {log.map((entry, index) => (
            <li key={index} className="flex flex-wrap gap-x-2 text-muted-foreground">
              <span className="text-foreground">{t(`invoices.log.${entry.entity}.${entry.action}`)}</span>
              <span>
                {formatDate(entry.recordedAt, { dateStyle: "medium", timeStyle: "short" })} ·{" "}
                {t("payments.recordedBy", { name: userName(entry.recordedBy) ?? t("treatments.unknown") })}
              </span>
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}
