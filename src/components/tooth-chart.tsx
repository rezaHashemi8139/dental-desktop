import { useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";
import { formatTeeth, isPatientRight, isUpper, parseTeeth, QUADRANTS, toothCode, type Quadrant, type Tooth } from "@/lib/teeth";
import { ToothMarks, useFormatToothNumber, useToothName } from "@/components/tooth-mark";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";

/** Width and depth of teeth 1 (central incisor) to 8 (third molar), relative to each other, as seen from above. */
const TOOTH_WIDTHS = [8.5, 6.5, 7.5, 7, 6.5, 10, 9.5, 8.5];
const TOOTH_DEPTHS = [7, 6.5, 8, 9, 9, 11, 10.5, 10];
const TOTAL_WIDTH = TOOTH_WIDTHS.reduce((sum, width) => sum + width, 0);

/** Each arch is a shallow arc of a large circle; the upper one opens downwards, the lower one, its mirror image, upwards. */
const VIEW_WIDTH = 464;
const VIEW_HEIGHT = 172;
const CENTER_X = VIEW_WIDTH / 2;
const RADIUS = 900;
/** The angle a quadrant covers, from the midline to its last tooth, in radians. */
const ARCH_ANGLE = 0.232;
const UPPER_FRONT_Y = 27;
const LOWER_FRONT_Y = VIEW_HEIGHT - UPPER_FRONT_Y;
/** Space left between neighbouring teeth, as a share of each tooth's room. */
const TOOTH_FILL = 0.92;
const GUM_WIDTH = 46;
const SIDE_LABEL_INSET = 26;

interface ToothShape {
  x: number;
  y: number;
  width: number;
  depth: number;
  /** In degrees. */
  rotation: number;
}

/** The teeth of the upper right quadrant, which sits on the viewer's left as the doctor faces the patient. */
const UPPER_RIGHT_SHAPES: ToothShape[] = (() => {
  let travelled = 0;
  return TOOTH_WIDTHS.map((relativeWidth, index) => {
    const room = (ARCH_ANGLE * relativeWidth) / TOTAL_WIDTH;
    const angle = (ARCH_ANGLE * travelled) / TOTAL_WIDTH + room / 2;
    travelled += relativeWidth;
    const width = room * RADIUS * TOOTH_FILL;
    return {
      x: CENTER_X - RADIUS * Math.sin(angle),
      y: UPPER_FRONT_Y + RADIUS * (1 - Math.cos(angle)),
      width,
      depth: (width * TOOTH_DEPTHS[index]) / relativeWidth,
      rotation: (-angle * 180) / Math.PI,
    };
  });
})();

/** A tooth's shape: the upper right one mirrored to the tooth's side and arch. */
function toothShape({ quadrant, position }: Tooth): ToothShape {
  const shape = UPPER_RIGHT_SHAPES[position - 1];
  const flipX = !isPatientRight(quadrant);
  const flipY = !isUpper(quadrant);
  return {
    ...shape,
    x: flipX ? VIEW_WIDTH - shape.x : shape.x,
    y: flipY ? VIEW_HEIGHT - shape.y : shape.y,
    rotation: flipX !== flipY ? -shape.rotation : shape.rotation,
  };
}

/** The gum under an arch, from its back on the viewer's left, round the front, to its back on the right. */
function gumPath(upper: boolean): string {
  const rise = RADIUS * (1 - Math.cos(ARCH_ANGLE));
  const y = upper ? UPPER_FRONT_Y + rise : LOWER_FRONT_Y - rise;
  const dx = RADIUS * Math.sin(ARCH_ANGLE);
  return `M ${CENTER_X - dx} ${y} A ${RADIUS} ${RADIUS} 0 0 ${upper ? 1 : 0} ${CENTER_X + dx} ${y}`;
}

const ALL_TEETH: Tooth[] = QUADRANTS.flatMap((quadrant) =>
  UPPER_RIGHT_SHAPES.map((_, index) => ({ quadrant, position: index + 1 })),
);

/** The teeth as seen, left to right: the upper arch (18 … 11, 21 … 28), then the lower one (48 … 41, 31 … 38). */
const ARCH_QUADRANTS: [right: Quadrant, left: Quadrant][] = [
  [1, 2],
  [4, 3],
];
export const ARCHES: Tooth[][] = ARCH_QUADRANTS.map(([right, left]) => [
  ...UPPER_RIGHT_SHAPES.map((_, index) => ({ quadrant: right, position: UPPER_RIGHT_SHAPES.length - index })),
  ...UPPER_RIGHT_SHAPES.map((_, index) => ({ quadrant: left, position: index + 1 })),
]);

/** The tooth an arrow key, Home or End moves to from `tooth`, along the arches as seen; null for other keys. */
export function moveFrom(tooth: Tooth, key: string): Tooth | null {
  const arch = ARCHES.findIndex((teeth) => teeth.some((other) => toothCode(other) === toothCode(tooth)));
  const index = ARCHES[arch].findIndex((other) => toothCode(other) === toothCode(tooth));
  const last = ARCHES[arch].length - 1;
  switch (key) {
    case "ArrowLeft":
      return ARCHES[arch][Math.max(index - 1, 0)];
    case "ArrowRight":
      return ARCHES[arch][Math.min(index + 1, last)];
    case "ArrowUp":
    case "ArrowDown":
      return ARCHES[1 - arch][index];
    case "Home":
      return ARCHES[arch][0];
    case "End":
      return ARCHES[arch][last];
    default:
      return null;
  }
}

/**
 * Picks teeth (FDI codes such as "36" or "11,12,21", or "" for none) on a picture
 * of the mouth as the doctor sees it: the patient's right on the left. Picking a
 * chosen tooth again takes it off; a value that is not FDI codes is replaced by the first pick.
 * One Tab stop: the arrow keys move along the arches as seen, Enter or Space picks (DESIGN-032).
 */
export function ToothChart({
  id,
  label,
  hint,
  value,
  onChange,
}: {
  id: string;
  label: string;
  hint: string;
  value: string;
  onChange: (code: string) => void;
}) {
  const { t } = useTranslation();
  const formatNumber = useFormatToothNumber();
  const toothName = useToothName();
  const selected = parseTeeth(value) ?? [];
  const selectedCodes = new Set(selected.map(toothCode));
  // The tooth that takes the Tab stop: the first picked one, else the upper right central incisor.
  const [active, setActive] = useState(() => (selected[0] ? toothCode(selected[0]) : "11"));
  const teethRefs = useRef(new Map<string, SVGGElement>());

  function toggle(tooth: Tooth) {
    const code = toothCode(tooth);
    onChange(formatTeeth(selectedCodes.has(code) ? selected.filter((other) => toothCode(other) !== code) : [...selected, tooth]));
  }

  function onKeyDown(event: KeyboardEvent, tooth: Tooth) {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      toggle(tooth);
      return;
    }
    const next = moveFrom(tooth, event.key);
    if (!next) return;
    event.preventDefault();
    setActive(toothCode(next));
    teethRefs.current.get(toothCode(next))?.focus();
  }

  return (
    <div className="flex flex-col gap-1.5">
      <div className="mb-1 flex items-center gap-2">
        <Label id={`${id}-label`}>{label}</Label>
        {selected.length > 0 && (
          <>
            <ToothMarks teeth={selected} className="text-sm" />
            <Button type="button" variant="ghost" size="xs" className="ms-auto" onClick={() => onChange("")}>
              {t("treatments.teeth.clear")}
            </Button>
          </>
        )}
      </div>
      <svg
        role="group"
        aria-labelledby={`${id}-label`}
        aria-describedby={`${id}-hint`}
        viewBox={`0 0 ${VIEW_WIDTH} ${VIEW_HEIGHT}`}
        className="w-full select-none"
      >
        {[true, false].map((upper) => (
          <path
            key={String(upper)}
            d={gumPath(upper)}
            strokeWidth={GUM_WIDTH}
            strokeLinecap="round"
            className="fill-none stroke-rose-200/60 dark:stroke-rose-950/60"
          />
        ))}
        <line x1={CENTER_X} y1={0} x2={CENTER_X} y2={VIEW_HEIGHT} strokeDasharray="3 4" className="stroke-border" />
        <text x={SIDE_LABEL_INSET} y={VIEW_HEIGHT / 2} textAnchor="middle" dominantBaseline="central" className="fill-muted-foreground text-[11px]">
          {t("treatments.teeth.right")}
        </text>
        <text
          x={VIEW_WIDTH - SIDE_LABEL_INSET}
          y={VIEW_HEIGHT / 2}
          textAnchor="middle"
          dominantBaseline="central"
          className="fill-muted-foreground text-[11px]"
        >
          {t("treatments.teeth.left")}
        </text>
        {ALL_TEETH.map((tooth) => {
          const { x, y, width, depth, rotation } = toothShape(tooth);
          const isSelected = selectedCodes.has(toothCode(tooth));
          return (
            <g
              key={toothCode(tooth)}
              ref={(element) => {
                if (element) teethRefs.current.set(toothCode(tooth), element);
                else teethRefs.current.delete(toothCode(tooth));
              }}
              role="button"
              tabIndex={toothCode(tooth) === active ? 0 : -1}
              aria-label={toothName(tooth)}
              aria-pressed={isSelected}
              onClick={() => {
                setActive(toothCode(tooth));
                toggle(tooth);
              }}
              onKeyDown={(event) => onKeyDown(event, tooth)}
              className="group cursor-pointer outline-none"
            >
              <title>{toothName(tooth)}</title>
              <rect
                x={-width / 2}
                y={-depth / 2}
                width={width}
                height={depth}
                rx={Math.min(width, depth) * 0.4}
                transform={`translate(${x} ${y}) rotate(${rotation})`}
                className={cn(
                  "transition-colors group-focus-visible:stroke-ring group-focus-visible:stroke-2",
                  isSelected ? "fill-primary stroke-primary" : "fill-background stroke-foreground/35 group-hover:fill-accent",
                )}
              />
              <text
                x={x}
                y={y}
                textAnchor="middle"
                dominantBaseline="central"
                className={cn("pointer-events-none text-[13px] font-medium", isSelected ? "fill-primary-foreground" : "fill-foreground")}
              >
                {formatNumber(tooth.position)}
              </text>
            </g>
          );
        })}
      </svg>
      <p id={`${id}-hint`} className="text-xs text-muted-foreground">
        {hint}
      </p>
    </div>
  );
}
