import { Controller, useFormContext } from "react-hook-form";
import { ClockIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { MoneyMovementFormValues, MoneyMovementValues } from "@/auth/schemas";
import { atLocalTime, localIsoDate, localTimeOfDay } from "@/i18n/calendar";
import { fieldError } from "@/lib/form";
import { PAYMENT_METHODS } from "@/lib/payments";
import { DateField } from "@/components/date-field";
import { FormField } from "@/components/form-field";
import { MoneyInput } from "@/components/money-input";
import { SelectField } from "@/components/select-field";
import { TextareaField } from "@/components/textarea-field";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

/** Longest notes Rust takes (MAX_NOTES_CHARS). */
const NOTES_MAX = 1000;
/** Room for the spaces a tracking code may be typed with, which are dropped. */
const REFERENCE_INPUT_MAX = 80;

/** The form values of a money movement that start at `at` (unix milliseconds). */
export function moneyMovementDefaults(at: number): Pick<MoneyMovementFormValues, "paidOn" | "paidTime"> {
  return { paidOn: localIsoDate(at), paidTime: localTimeOfDay(at) };
}

/**
 * When the money moved, unix milliseconds. An unchanged minute keeps the seconds
 * `original` was saved with.
 */
export function paidAtOf(values: MoneyMovementValues, original?: number): number {
  const at = atLocalTime(values.paidOn!, values.paidTime);
  return original !== undefined && Math.floor(original / 60_000) * 60_000 === at ? original : at;
}

/**
 * The amount, date and time, method, tracking code and notes of money paid,
 * inside a <FormProvider> of a form built on moneyMovementSchema (src/auth/schemas.ts).
 * `id` prefixes the inputs' ids.
 */
export function PaymentFields({ id, amountLabel, paidOnLabel }: { id: string; amountLabel: string; paidOnLabel: string }) {
  const { t } = useTranslation();
  const {
    control,
    register,
    setValue,
    formState: { errors },
  } = useFormContext<MoneyMovementFormValues, unknown, MoneyMovementValues>();
  const methods = PAYMENT_METHODS.map((method) => ({ value: method, label: t(`payments.methods.${method}`) }));

  return (
    <>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor={`${id}-amount`} className="mb-1">
          {amountLabel}
        </Label>
        <Controller
          control={control}
          name="amount"
          render={({ field, fieldState }) => (
            <MoneyInput
              id={`${id}-amount`}
              ref={field.ref}
              aria-invalid={!!fieldState.error}
              aria-describedby={fieldState.error ? `${id}-amount-error` : undefined}
              value={field.value}
              onChange={field.onChange}
            />
          )}
        />
        {errors.amount && (
          <p id={`${id}-amount-error`} className="text-xs text-destructive">
            {fieldError(errors.amount)}
          </p>
        )}
      </div>

      <Controller
        control={control}
        name="paidOn"
        render={({ field, fieldState }) => (
          <DateField
            id={`${id}-date`}
            label={paidOnLabel}
            error={fieldError(fieldState.error)}
            value={field.value}
            onChange={field.onChange}
          />
        )}
      />

      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor={`${id}-time`} className="mb-1">
            {t("payments.fields.time")}
          </Label>
          <div className="flex items-center gap-1">
            <Input
              id={`${id}-time`}
              type="time"
              dir="ltr"
              className="min-w-0 flex-1 rtl:text-end"
              aria-invalid={!!errors.paidTime}
              aria-describedby={errors.paidTime ? `${id}-time-error` : undefined}
              {...register("paidTime")}
            />
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              className="shrink-0 text-muted-foreground"
              aria-label={t("payments.now")}
              title={t("payments.now")}
              onClick={() => {
                const { paidOn, paidTime } = moneyMovementDefaults(Date.now());
                setValue("paidOn", paidOn, { shouldValidate: true });
                setValue("paidTime", paidTime, { shouldValidate: true });
              }}
            >
              <ClockIcon />
            </Button>
          </div>
          {errors.paidTime && (
            <p id={`${id}-time-error`} className="text-xs text-destructive">
              {fieldError(errors.paidTime)}
            </p>
          )}
        </div>
        <Controller
          control={control}
          name="method"
          render={({ field }) => (
            <SelectField
              id={`${id}-method`}
              label={t("payments.fields.method")}
              placeholder={t("payments.fields.method")}
              error={fieldError(errors.method)}
              options={methods}
              value={field.value}
              onValueChange={field.onChange}
              triggerRef={field.ref}
            />
          )}
        />
      </div>

      <FormField
        id={`${id}-reference`}
        label={t("payments.fields.reference")}
        hint={t("payments.hints.reference")}
        error={fieldError(errors.reference)}
        maxLength={REFERENCE_INPUT_MAX}
        latin
        {...register("reference")}
      />
      <TextareaField
        id={`${id}-notes`}
        label={t("payments.fields.notes")}
        error={fieldError(errors.notes)}
        maxLength={NOTES_MAX}
        rows={2}
        {...register("notes")}
      />
    </>
  );
}
