import { useEffect, useState, type ChangeEvent } from "react";
import { Controller, useForm, useWatch, type Control, type UseFormSetValue } from "react-hook-form";
import { zodResolver } from "@hookform/resolvers/zod";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { supplierSchema, type SupplierFormValues, type SupplierValues } from "@/auth/schemas";
import { sortByName, type Province } from "@/auth/setup";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { fieldError } from "@/lib/form";
import {
  saveSupplier,
  SUPPLIER_ADDRESS_MAX,
  SUPPLIER_KINDS,
  SUPPLIER_NAME_MAX,
  SUPPLIER_NOTES_MAX,
  supplierCities,
  type Supplier,
} from "@/lib/suppliers";
import { NO_CHOICE } from "@/components/expense-parts";
import { FormField } from "@/components/form-field";
import { SelectField } from "@/components/select-field";
import { SupplierSuggestions } from "@/components/supplier-suggestions";
import { TextareaField } from "@/components/textarea-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** Room for spaces and dashes in a phone number, which Rust drops. */
const PHONE_INPUT_MAX = 20;

/** Rust errors that belong to one field. */
const FIELD_ERRORS: Record<string, "mobile" | "landline"> = {
  "suppliers.errors.invalidMobile": "mobile",
  "suppliers.errors.invalidLandline": "landline",
};

/**
 * Adds a supplier or outside collaborator typed here, or edits one (`supplier`).
 * While a new one's name or phone is typed, the same supplier added by another
 * clinic is offered to pick instead. Only these details are shared with other
 * clinics that use the same supplier, never the notes or anything financial. The server
 * refuses a supplier it already has under the same mobile, landline or name in
 * the same city.
 */
export function SupplierDialog({
  open,
  onOpenChange,
  supplier,
  onSaved,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  supplier?: Supplier;
  onSaved: (supplier: Supplier) => void;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent aria-describedby={undefined} className="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-lg">
        {open && <SupplierForm supplier={supplier} onSaved={onSaved} onCancel={() => onOpenChange(false)} />}
      </DialogContent>
    </Dialog>
  );
}

function SupplierForm({
  supplier,
  onSaved,
  onCancel,
}: {
  supplier?: Supplier;
  onSaved: (supplier: Supplier) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  // What was last typed in the name or a phone number, to find the supplier already registered.
  const [lookup, setLookup] = useState("");
  const lookupOnChange = { onChange: (e: ChangeEvent<HTMLInputElement>) => setLookup(e.target.value) };
  const {
    control,
    register,
    setValue,
    setError: setFieldError,
    handleSubmit,
    formState: { errors, isSubmitting },
  } = useForm<SupplierFormValues, unknown, SupplierValues>({
    resolver: zodResolver(supplierSchema),
    defaultValues: {
      kind: supplier?.kind ?? "company",
      name: supplier?.name ?? "",
      mobile: supplier?.mobile ?? "",
      landline: supplier?.landline ?? "",
      // Filled in once the cities are loaded.
      provinceId: NO_CHOICE,
      cityId: supplier?.cityId ? String(supplier.cityId) : NO_CHOICE,
      address: supplier?.address ?? "",
      notes: supplier?.notes ?? "",
    },
  });

  async function submit(values: SupplierValues) {
    setError(null);
    try {
      const saved = await saveSupplier(
        {
          kind: values.kind,
          name: values.name,
          mobile: values.mobile,
          landline: values.landline,
          address: values.address,
          cityId: values.cityId === NO_CHOICE ? 0 : Number(values.cityId),
          notes: values.notes,
        },
        supplier?.id,
      );
      onSaved(saved);
    } catch (e) {
      const message = toRustMessage(e);
      const field = FIELD_ERRORS[message.key];
      if (field) setFieldError(field, { message: message.key }, { shouldFocus: true });
      else setError(message);
    }
  }

  const kinds = SUPPLIER_KINDS.map((kind) => ({ value: kind, label: t(`suppliers.kinds.${kind}`) }));

  return (
    <form className="flex flex-col gap-4" onSubmit={handleSubmit(submit)} noValidate>
      <DialogHeader>
        <DialogTitle>{supplier ? t("suppliers.dialog.editTitle") : t("suppliers.dialog.addTitle")}</DialogTitle>
      </DialogHeader>

      <div className="grid gap-4 sm:grid-cols-[10rem_1fr]">
        <Controller
          control={control}
          name="kind"
          render={({ field }) => (
            <SelectField
              id="supplier-kind"
              label={t("suppliers.fields.kind")}
              placeholder={t("suppliers.fields.kind")}
              error={fieldError(errors.kind)}
              options={kinds}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
        <FormField
          id="supplier-name"
          label={t("suppliers.fields.name")}
          error={fieldError(errors.name)}
          maxLength={SUPPLIER_NAME_MAX}
          autoFocus
          {...register("name", lookupOnChange)}
        />
      </div>

      <div className="grid gap-4 sm:grid-cols-2">
        <FormField
          id="supplier-mobile"
          label={t("suppliers.fields.mobile")}
          hint={t("suppliers.hints.mobile")}
          error={fieldError(errors.mobile)}
          inputMode="tel"
          dir="ltr"
          maxLength={PHONE_INPUT_MAX}
          {...register("mobile", lookupOnChange)}
        />
        <FormField
          id="supplier-landline"
          label={t("suppliers.fields.landline")}
          hint={t("suppliers.hints.landline")}
          error={fieldError(errors.landline)}
          inputMode="tel"
          dir="ltr"
          maxLength={PHONE_INPUT_MAX}
          {...register("landline", lookupOnChange)}
        />
      </div>

      {!supplier && <SupplierSuggestions query={lookup} onAdded={onSaved} />}

      <div className="grid gap-4 sm:grid-cols-2">
        <CityFields control={control} setValue={setValue} cityId={supplier?.cityId ?? 0} />
      </div>

      <TextareaField
        id="supplier-address"
        label={t("suppliers.fields.address")}
        error={fieldError(errors.address)}
        maxLength={SUPPLIER_ADDRESS_MAX}
        rows={2}
        {...register("address")}
      />

      <TextareaField
        id="supplier-notes"
        label={t("payments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={SUPPLIER_NOTES_MAX}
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

/**
 * The supplier's province, then one of its cities, both optional. The list is
 * kept on this computer once fetched, so it works offline afterwards.
 */
function CityFields({
  control,
  setValue,
  cityId,
}: {
  control: Control<SupplierFormValues>;
  setValue: UseFormSetValue<SupplierFormValues>;
  /** The supplier's city when the form opened; 0 for none. */
  cityId: number;
}) {
  const { t } = useTranslation();
  const [provinces, setProvinces] = useState<Province[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const provinceId = useWatch({ control, name: "provinceId" });

  useEffect(() => {
    let current = true;
    supplierCities().then(
      (list) => {
        if (!current) return;
        setProvinces(sortByName(list));
        const province = list.find((candidate) => candidate.cities.some((city) => city.id === cityId));
        if (province) setValue("provinceId", String(province.id));
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [cityId, setValue]);

  if (error) {
    return (
      <Alert className="sm:col-span-2">
        <AlertDescription>{translateMessage(error)}</AlertDescription>
      </Alert>
    );
  }

  const none = { value: NO_CHOICE, label: t("suppliers.noCity") };
  const loading = t("setup.placeholders.loading");
  const cities = provinces?.find((province) => String(province.id) === provinceId)?.cities ?? [];
  return (
    <>
      <Controller
        control={control}
        name="provinceId"
        render={({ field }) => (
          <SelectField
            id="supplier-province"
            label={t("setup.fields.province")}
            placeholder={provinces ? t("setup.placeholders.province") : loading}
            error={null}
            disabled={!provinces}
            options={[none, ...(provinces ?? []).map((province) => ({ value: String(province.id), label: province.name }))]}
            value={field.value}
            onValueChange={(value) => {
              field.onChange(value);
              // The city belongs to the province.
              setValue("cityId", NO_CHOICE);
            }}
            triggerRef={field.ref}
          />
        )}
      />
      <Controller
        control={control}
        name="cityId"
        render={({ field }) => (
          <SelectField
            id="supplier-city"
            label={t("setup.fields.city")}
            placeholder={provinces ? t("setup.placeholders.city") : loading}
            error={null}
            disabled={provinceId === NO_CHOICE}
            options={[none, ...cities.map((city) => ({ value: String(city.id), label: city.name }))]}
            value={field.value}
            onValueChange={field.onChange}
            triggerRef={field.ref}
          />
        )}
      />
    </>
  );
}
