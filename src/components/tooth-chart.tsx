import type { KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";
import { formatTeeth, isPatientRight, isUpper, parseTeeth, QUADRANTS, toothCode, type Tooth } from "@/lib/teeth";
import { ToothMarks, useFormatToothNumber, useToothName } from "@/components/tooth-mark";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";

/** Width and depth of teeth 1 (central incisor) to 8 (third molar), relative to each other, as seen from above. */
const TOOTH_WIDTHS = [8.5, 6.5, 7.5, 7, 6.5, 10, 9.5, 8.5];
const TOOTH_DEPTHS = [7, 6.5, 8, 9, 9, 11, 10.5, 10];
const TOTAL_WIDTH = TOOTH_WIDTHS.reduce((sum, width) => sum + width, 0);

/** Each arch is half an ellipse; the upper one opens downwards, the lower one, its mirror image, upwards. */
const VIEW_WIDTH = 260;
const VIEW_HEIGHT = 330;
const CENTER_X = VIEW_WIDTH / 2;
const RADIUS_X = 100;
const RADIUS_Y = 118;
const UPPER_BASE_Y = 152;
const LOWER_BASE_Y = 178;
const MIRROR_Y = UPPER_BASE_Y + LOWER_BASE_Y;
/** Where the teeth of a quadrant start (at the midline) and end along the arch, in radians. */
const ARCH_START = Math.PI / 2;
const ARCH_END = (170 / 180) * Math.PI;
/** Space left between neighbouring teeth, as a share of each tooth's room. */
const TOOTH_FILL = 0.92;
const GUM_WIDTH = 40;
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
    const room = ((ARCH_END - ARCH_START) * relativeWidth) / TOTAL_WIDTH;
    const angle = ARCH_START + ((ARCH_END - ARCH_START) * travelled) / TOTAL_WIDTH + room / 2;
    travelled += relativeWidth;
    const sin = Math.sin(angle);
    const cos = Math.cos(angle);
    const width = room * Math.hypot(RADIUS_X * sin, RADIUS_Y * cos) * TOOTH_FILL;
    return {
      x: CENTER_X + RADIUS_X * cos,
      y: UPPER_BASE_Y - RADIUS_Y * sin,
      width,
      depth: (width * TOOTH_DEPTHS[index]) / relativeWidth,
      rotation: (Math.atan2(-RADIUS_Y * cos, -RADIUS_X * sin) * 180) / Math.PI,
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
    y: flipY ? MIRROR_Y - shape.y : shape.y,
    rotation: flipX !== flipY ? -shape.rotation : shape.rotation,
  };
}

/** The gum under an arch, from its back on the viewer's left, round the front, to its back on the right. */
function gumPath(upper: boolean): string {
  const backY = RADIUS_Y * Math.sin(ARCH_END);
  const y = upper ? UPPER_BASE_Y - backY : LOWER_BASE_Y + backY;
  const dx = RADIUS_X * Math.cos(ARCH_END);
  return `M ${CENTER_X + dx} ${y} A ${RADIUS_X} ${RADIUS_Y} 0 0 ${upper ? 1 : 0} ${CENTER_X - dx} ${y}`;
}

const ALL_TEETH: Tooth[] = QUADRANTS.flatMap((quadrant) =>
  UPPER_RIGHT_SHAPES.map((_, index) => ({ quadrant, position: index + 1 })),
);

/**
 * Picks teeth (FDI codes such as "36" or "11,12,21", or "" for none) on a picture
 * of the mouth as the doctor sees it: the patient's right on the left. Picking a
 * chosen tooth again takes it off; a value that is not FDI codes is replaced by the first pick.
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

  function toggle(tooth: Tooth) {
    const code = toothCode(tooth);
    onChange(formatTeeth(selectedCodes.has(code) ? selected.filter((other) => toothCode(other) !== code) : [...selected, tooth]));
  }

  function onKeyDown(event: KeyboardEvent, tooth: Tooth) {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    toggle(tooth);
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
        className="mx-auto w-full max-w-64 select-none"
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
        <text x={SIDE_LABEL_INSET} y={MIRROR_Y / 2} textAnchor="middle" dominantBaseline="central" className="fill-muted-foreground text-[11px]">
          {t("treatments.teeth.right")}
        </text>
        <text
          x={VIEW_WIDTH - SIDE_LABEL_INSET}
          y={MIRROR_Y / 2}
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
              role="button"
              tabIndex={0}
              aria-label={toothName(tooth)}
              aria-pressed={isSelected}
              onClick={() => toggle(tooth)}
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
                className={cn("pointer-events-none text-[10px] font-medium", isSelected ? "fill-primary-foreground" : "fill-foreground")}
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
