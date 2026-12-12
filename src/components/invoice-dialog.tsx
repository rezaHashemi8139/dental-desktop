import { useEffect, useState } from "react";
import { Controller, useFieldArray, useForm, useWatch, type Control } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon, PlusIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { invoiceSchema, type InvoiceFormValues, type InvoiceValues } from "@/auth/schemas";
import { atLocalTime, localIsoDate } from "@/i18n/calendar";
import { parseAmount, useCurrencyUnit, useFormatMoney } from "@/i18n/currency";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { useLanguage } from "@/i18n/use-language";
import { fieldError } from "@/lib/form";
import {
  INVOICE_ITEMS_MAX,
  ITEM_NAME_MAX,
  ITEM_UNIT_MAX,
  invoiceUnits,
  itemTotal,
  saveInvoice,
  type Invoice,
  type Item,
} from "@/lib/invoices";
import { listSuppliers, type Supplier } from "@/lib/suppliers";
import { DateField } from "@/components/date-field";
import { DiscountedAmount } from "@/components/discounted-amount";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

/** Longest notes (MAX_NOTES_CHARS in src-tauri/src/invoices.rs). */
const NOTES_MAX = 1000;
/** Longest quantity typed, e.g. "1,000,000.5". */
const QUANTITY_INPUT_MAX = 16;
/** The time of day an invoice's date is saved at. */
const ISSUED_TIME = "12:00";
/** UnitField's choices besides the units: a unit is trimmed, so it never starts with a space. */
const NO_UNIT = " none";
const NEW_UNIT = " new";

interface InvoiceFormProps {
  /** The invoice being edited, with its items. */
  invoice?: { invoice: Invoice; items: Item[] };
  onSaved: (invoice: Invoice) => void;
}

/**
 * Records a supplier's invoice (medical supplies, or work done outside the
 * clinic such as by a lab), or edits one: its items, each with a quantity and unit
 * price, and an optional discount. Totals are shown while typing; Rust computes the saved ones.
 */
export function InvoiceDialog({
  open,
  onOpenChange,
  ...props
}: InvoiceFormProps & { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-3xl">
        {open && <InvoiceForm {...props} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function InvoiceForm({ invoice, onSaved, onCancel }: InvoiceFormProps & { onCancel: () => void }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const [error, setError] = useState<RustMessage | null>(null);
  // The clinic's suppliers that are not archived; null while loading.
  const [suppliers, setSuppliers] = useState<Supplier[] | null>(null);
  const [units, setUnits] = useState<string[]>([]);
  const currencyUnit = useCurrencyUnit();
  const unitPriceLabel = `${t("invoices.items.unitPrice")} (${currencyUnit})`;
  const quantityText = (quantity: number) => quantity.toLocaleString(language.code, { useGrouping: false });
  const emptyItem = { name: "", unit: "", quantity: quantityText(1), unitPrice: null };
  const {
    control,
    register,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<InvoiceFormValues, unknown, InvoiceValues>({
    resolver: zodResolver(invoiceSchema(language.code)),
    defaultValues: {
      supplierId: invoice?.invoice.supplierId ?? "",
      issuedOn: localIsoDate(invoice?.invoice.issuedAt ?? Date.now()),
      notes: invoice?.invoice.notes ?? "",
      items: invoice?.items.map(({ name, unit, quantity, unitPrice }) => ({ name, unit, quantity: quantityText(quantity), unitPrice })) ?? [
        emptyItem,
      ],
      discount: invoice?.invoice.discount || null,
    },
  });
  const items = useFieldArray({ control, name: "items" });

  useEffect(() => {
    let current = true;
    listSuppliers("").then(
      (list) => current && setSuppliers(list),
      (e) => current && setError(toRustMessage(e)),
    );
    // Without them, units are typed.
    invoiceUnits().then(
      (list) => current && setUnits(list),
      () => {},
    );
    return () => {
      current = false;
    };
  }, []);

  async function submit(values: InvoiceValues) {
    setError(null);
    try {
      const issuedAt = atLocalTime(values.issuedOn!, ISSUED_TIME);
      const saved = await saveInvoice(
        {
          supplierId: values.supplierId,
          // An unchanged day keeps the time it was saved with.
          issuedAt: invoice && localIsoDate(invoice.invoice.issuedAt) === values.issuedOn ? invoice.invoice.issuedAt : issuedAt,
          notes: values.notes,
          items: values.items.map((item) => ({ ...item, unitPrice: item.unitPrice! })),
          discount: values.discount ?? 0,
        },
        invoice?.invoice.id,
      );
      onSaved(saved);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  // The invoice's supplier stays offered even if archived since.
  const supplierOptions = (suppliers ?? []).map((supplier) => ({ value: supplier.id, label: supplier.name }));
  if (invoice && !supplierOptions.some((option) => option.value === invoice.invoice.supplierId)) {
    supplierOptions.push({ value: invoice.invoice.supplierId, label: invoice.invoice.supplierName });
  }

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>
          {invoice
            ? t("invoices.dialog.editTitle", { number: invoice.invoice.number.toLocaleString(language.code) })
            : t("invoices.dialog.addTitle")}
        </DialogTitle>
        <DialogDescription>{t("payments.localOnly")}</DialogDescription>
      </DialogHeader>

      <div className="grid gap-4 sm:grid-cols-2">
        <Controller
          control={control}
          name="supplierId"
          render={({ field, fieldState }) => (
            <SelectField
              id="invoice-supplier"
              label={t("invoices.fields.supplier")}
              placeholder={
                !suppliers
                  ? t("setup.placeholders.loading")
                  : supplierOptions.length
                    ? t("invoices.placeholders.supplier")
                    : t("invoices.noSuppliers")
              }
              error={fieldError(fieldState.error)}
              disabled={supplierOptions.length === 0}
              options={supplierOptions}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
        <Controller
          control={control}
          name="issuedOn"
          render={({ field, fieldState }) => (
            <DateField
              id="invoice-date"
              label={t("invoices.fields.issuedOn")}
              error={fieldError(fieldState.error)}
              value={field.value}
              onChange={field.onChange}
            />
          )}
        />
      </div>

      <fieldset className="flex flex-col gap-2">
        <legend className="mb-2 text-sm font-medium">{t("invoices.fields.items")}</legend>
        <div className="hidden grid-cols-[1fr_6rem_6rem_9rem_7rem_2rem] gap-2 px-1 text-xs text-muted-foreground sm:grid">
          <span>{t("invoices.items.name")}</span>
          <span>{t("invoices.items.unit")}</span>
          <span>{t("invoices.items.quantity")}</span>
          <span>{unitPriceLabel}</span>
          <span className="text-end">{t("invoices.items.total")}</span>
        </div>
        {items.fields.map((field, index) => {
          const itemErrors = errors.items?.[index];
          const rowError = itemErrors?.name ?? itemErrors?.quantity ?? itemErrors?.unitPrice;
          return (
            <div key={field.id} className="flex flex-col gap-1">
              {/* Aligned at the top: the price's amount in words below it leaves the inputs on one line. */}
              <div className="grid grid-cols-2 items-start gap-2 sm:grid-cols-[1fr_6rem_6rem_9rem_7rem_2rem]">
                <Input
                  className="col-span-2 sm:col-span-1"
                  placeholder={t("invoices.items.name")}
                  aria-label={t("invoices.items.name")}
                  aria-invalid={!!itemErrors?.name}
                  maxLength={ITEM_NAME_MAX}
                  {...register(`items.${index}.name`)}
                />
                <Controller
                  control={control}
                  name={`items.${index}.unit`}
                  render={({ field: unit }) => <UnitField units={units} value={unit.value} onChange={unit.onChange} />}
                />
                <Input
                  inputMode="decimal"
                  aria-label={t("invoices.items.quantity")}
                  aria-invalid={!!itemErrors?.quantity}
                  maxLength={QUANTITY_INPUT_MAX}
                  {...register(`items.${index}.quantity`)}
                />
                <Controller
                  control={control}
                  name={`items.${index}.unitPrice`}
                  render={({ field: price }) => (
                    <MoneyInput
                      showUnit={false}
                      ref={price.ref}
                      aria-label={unitPriceLabel}
                      aria-invalid={!!itemErrors?.unitPrice}
                      value={price.value}
                      onChange={price.onChange}
                    />
                  )}
                />
                <ItemTotal control={control} index={index} />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  className="mt-1 text-destructive"
                  aria-label={t("invoices.items.remove")}
                  title={t("invoices.items.remove")}
                  disabled={items.fields.length === 1}
                  onClick={() => items.remove(index)}
                >
                  <Trash2Icon />
                </Button>
              </div>
              {rowError && <p className="text-xs text-destructive">{fieldError(rowError)}</p>}
            </div>
          );
        })}
        {errors.items?.root && <p className="text-xs text-destructive">{fieldError(errors.items.root)}</p>}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={items.fields.length >= INVOICE_ITEMS_MAX}
            onClick={() => items.append(emptyItem)}
          >
            <PlusIcon data-icon="inline-start" />
            {t("invoices.items.add")}
          </Button>
          <InvoiceTotal control={control} />
        </div>
      </fieldset>

      <div className="flex flex-col gap-1.5 sm:max-w-60">
        <Label htmlFor="invoice-discount" className="mb-1">
          {t("invoices.totals.discount")}
        </Label>
        <Controller
          control={control}
          name="discount"
          render={({ field, fieldState }) => (
            <MoneyInput
              id="invoice-discount"
              ref={field.ref}
              aria-invalid={!!fieldState.error}
              aria-describedby={fieldState.error ? "invoice-discount-error" : undefined}
              value={field.value}
              onChange={field.onChange}
            />
          )}
        />
        {errors.discount && (
          <p id="invoice-discount-error" className="text-xs text-destructive">
            {fieldError(errors.discount)}
          </p>
        )}
      </div>

      <TextareaField
        id="invoice-notes"
        label={t("payments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={NOTES_MAX}
        rows={2}
        {...register("notes")}
      />

      {error && (
        <Alert variant="destructive">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}

      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel} disabled={isSubmitting}>
          {t("patients.dialog.cancel")}
        </Button>
        <Button type="submit" disabled={isSubmitting}>
          {isSubmitting && <LoaderCircleIcon className="animate-spin" />}
          {isSubmitting ? t("patients.dialog.saving") : t("patients.dialog.save")}
        </Button>
      </DialogFooter>
    </form>
  );
}

type FormControl = Control<InvoiceFormValues, unknown, InvoiceValues>;

/** An item's unit, picked from those used before; "new unit" turns the list into an input. */
function UnitField({ units, value, onChange }: { units: string[]; value: string; onChange: (unit: string) => void }) {
  const { t } = useTranslation();
  const [typing, setTyping] = useState(false);

  if (typing || units.length === 0 || (value !== "" && !units.includes(value))) {
    return (
      <Input
        autoFocus={typing}
        placeholder={t("invoices.items.unitPlaceholder")}
        aria-label={t("invoices.items.unit")}
        maxLength={ITEM_UNIT_MAX}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        // Left empty: back to the list.
        onBlur={() => value.trim() === "" && setTyping(false)}
      />
    );
  }
  return (
    <Select
      value={value}
      onValueChange={(next) => {
        if (next === NEW_UNIT) setTyping(true);
        else onChange(next === NO_UNIT ? "" : next);
      }}
    >
      <SelectTrigger aria-label={t("invoices.items.unit")}>
        <SelectValue placeholder={t("invoices.items.unit")} />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value={NO_UNIT}>{t("invoices.items.noUnit")}</SelectItem>
        {units.map((unit) => (
          <SelectItem key={unit} value={unit}>
            {unit}
          </SelectItem>
        ))}
        <SelectItem value={NEW_UNIT}>{t("invoices.items.newUnit")}</SelectItem>
      </SelectContent>
    </Select>
  );
}

/** An item's total as typed so far; 0 while its quantity or price is not a number yet. */
function typedTotal(item: InvoiceFormValues["items"][number], languageCode: string): number {
  const quantity = parseAmount(item.quantity, languageCode);
  return quantity && item.unitPrice !== null && Number.isFinite(quantity) ? itemTotal(quantity, item.unitPrice) : 0;
}

function ItemTotal({ control, index }: { control: FormControl; index: number }) {
  const { language } = useLanguage();
  const formatMoney = useFormatMoney();
  const item = useWatch({ control, name: `items.${index}` });
  return <span className="truncate text-end text-sm leading-9 tabular-nums">{formatMoney(typedTotal(item, language.code))}</span>;
}

function InvoiceTotal({ control }: { control: FormControl }) {
  const { t } = useTranslation();
  const { language } = useLanguage();
  const items = useWatch({ control, name: "items" });
  const discount = useWatch({ control, name: "discount" }) ?? 0;
  const subtotal = items.reduce((sum, item) => sum + typedTotal(item, language.code), 0);
  return (
    <span className="flex items-start gap-1 text-sm">
      {t("invoices.totals.total")}:
      <DiscountedAmount before={subtotal} discount={discount} total={subtotal - discount} className="font-semibold" />
    </span>
  );
}
