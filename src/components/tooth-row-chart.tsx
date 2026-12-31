import { useRef, useState, type KeyboardEvent } from "react";
import { healthyTooth, isGone, toothNumber } from "@/lib/tooth-state";
import { isPatientRight, isUpper, toothCode, type Tooth } from "@/lib/teeth";
import { cn } from "@/lib/utils";
import type { Mouth } from "@/lib/mouth/tooth-sizes";
import { ARCHES, moveFrom } from "@/components/tooth-chart";
import { TOOTH_MARK_CLASSES, toothMarks, useToothSummary } from "@/components/tooth-details";
import { useFormatToothNumber, useToothName } from "@/components/tooth-mark";

const FIRST_TOOTH: Tooth = { quadrant: 1, position: 1 };

/** Which way a picture turns for a tooth that tilts towards the midline. */
const tiltDirection = ({ quadrant }: Tooth) => (isPatientRight(quadrant) === isUpper(quadrant) ? -1 : 1);

/**
 * All teeth in two rows as the doctor sees them, each with its picture (`pictures`, none without 3D) and colours for
 * what is recorded. One Tab stop: the arrow keys move along the rows, Enter or Space selects.
 */
export function ToothRowChart({
  label,
  mouth,
  pictures,
  selected,
  onSelect,
}: {
  label: string;
  mouth: Mouth;
  pictures?: ReadonlyMap<number, string>;
  selected: number | null;
  onSelect: (number: number) => void;
}) {
  const formatNumber = useFormatToothNumber();
  const toothName = useToothName();
  const summary = useToothSummary();
  const [active, setActive] = useState(FIRST_TOOTH);
  const buttons = useRef(new Map<string, HTMLButtonElement>());

  function onKeyDown(event: KeyboardEvent, tooth: Tooth) {
    const next = moveFrom(tooth, event.key);
    if (!next) return;
    event.preventDefault();
    setActive(next);
    buttons.current.get(toothCode(next))?.focus();
  }

  function toothButton(tooth: Tooth) {
    const code = toothCode(tooth);
    const number = toothNumber(tooth);
    const state = mouth.get(number) ?? healthyTooth(number);
    const name = [toothName(tooth), summary(state)].filter(Boolean).join(": ");
    const picture = pictures?.get(number);
    return (
      <button
        key={code}
        ref={(element) => {
          if (element) buttons.current.set(code, element);
          else buttons.current.delete(code);
        }}
        type="button"
        tabIndex={code === toothCode(active) ? 0 : -1}
        aria-pressed={number === selected}
        aria-label={name}
        title={name}
        onClick={() => {
          setActive(tooth);
          onSelect(number);
        }}
        onKeyDown={(event) => onKeyDown(event, tooth)}
        className={cn(
          "flex min-w-0 flex-1 items-center gap-1 rounded-md border border-transparent px-0.5 py-1 outline-none hover:bg-muted focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 aria-pressed:border-primary aria-pressed:bg-primary/10",
          isUpper(tooth.quadrant) ? "flex-col" : "flex-col-reverse",
        )}
      >
        {picture && (
          <img
            src={picture}
            alt=""
            draggable={false}
            className={cn("h-16 w-auto max-w-full object-contain", isGone(state) && "opacity-20 grayscale")}
            style={{ rotate: `${tiltDirection(tooth) * state.mesialTilt}deg` }}
          />
        )}
        <span className="text-xs font-medium tabular-nums">{formatNumber(tooth.position)}</span>
        <span className="flex h-2 gap-0.5">
          {toothMarks(state).map((mark) => (
            <span key={mark} className={cn("size-2 rounded-full", TOOTH_MARK_CLASSES[mark])} />
          ))}
        </span>
      </button>
    );
  }

  return (
    <div role="group" aria-label={label} dir="ltr" className="overflow-x-auto p-1">
      <div className="flex min-w-[38rem] flex-col divide-y">
        {ARCHES.map((teeth) => (
          // A gap at the midline.
          <div key={toothCode(teeth[0])} className="flex py-1 *:nth-9:ms-4">
            {teeth.map(toothButton)}
          </div>
        ))}
      </div>
    </div>
  );
}
