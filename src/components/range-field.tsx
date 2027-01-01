import { useId, type CSSProperties } from "react";
import { cn } from "@/lib/utils";
import { Label } from "@/components/ui/label";

/** Drawn with ::-webkit-slider-*, which the web views of all three systems support, like the scrollbars in index.css. */
const TRACK_CLASSES = cn(
  "[&::-webkit-slider-runnable-track]:h-1.5 [&::-webkit-slider-runnable-track]:rounded-full [&::-webkit-slider-runnable-track]:bg-input",
  "[--fill-side:to_right] rtl:[--fill-side:to_left]",
  "[&::-webkit-slider-runnable-track]:bg-[linear-gradient(var(--fill-side),transparent_var(--fill-from),var(--brand-start)_var(--fill-from),var(--brand-end)_var(--fill-to),transparent_var(--fill-to))]",
);
const THUMB_CLASSES = cn(
  "[&::-webkit-slider-thumb]:-mt-[5px] [&::-webkit-slider-thumb]:size-4 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full",
  "[&::-webkit-slider-thumb]:border-2 [&::-webkit-slider-thumb]:border-primary [&::-webkit-slider-thumb]:bg-background dark:[&::-webkit-slider-thumb]:bg-foreground",
  "[&::-webkit-slider-thumb]:shadow-sm [&::-webkit-slider-thumb]:ring-primary/20 [&::-webkit-slider-thumb]:transition-shadow",
  "enabled:hover:[&::-webkit-slider-thumb]:ring-4 enabled:active:[&::-webkit-slider-thumb]:ring-6",
  "focus-visible:[&::-webkit-slider-thumb]:ring-4 focus-visible:[&::-webkit-slider-thumb]:ring-ring/50",
);

/** Where the middle of the thumb (1rem wide) is on the track, for a value this far (0 to 1) along it. */
function thumbPosition(fraction: number): string {
  return fraction === 0 ? "0%" : `calc(0.5rem + (100% - 1rem) * ${fraction})`;
}

/** A labelled slider with its value beside the label. The track is filled from zero, or from the end nearest to it. */
export function RangeField({
  label,
  value,
  valueText,
  min,
  max,
  step,
  onChange,
}: {
  label: string;
  value: number;
  valueText: string;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
}) {
  const id = useId();
  const zero = Math.min(Math.max(0, min), max);
  const fill = {
    "--fill-from": thumbPosition((Math.min(value, zero) - min) / (max - min)),
    "--fill-to": thumbPosition((Math.max(value, zero) - min) / (max - min)),
  } as CSSProperties;
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id}>{label}</Label>
        <output htmlFor={id} className="rounded-full bg-primary/10 px-2 py-0.5 text-xs font-medium tabular-nums">
          {valueText}
        </output>
      </div>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-valuetext={valueText}
        onChange={(event) => onChange(event.target.valueAsNumber)}
        style={fill}
        className={cn(
          "h-5 w-full cursor-pointer appearance-none bg-transparent outline-none disabled:cursor-default disabled:opacity-50",
          TRACK_CLASSES,
          THUMB_CLASSES,
        )}
      />
    </div>
  );
}
