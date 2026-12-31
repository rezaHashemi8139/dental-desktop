import type { Tooth } from "@/lib/teeth";

/**
 * The state of a tooth in the profile of a patient's mouth (src-tauri/src/teeth.rs) and how the choices on the
 * 3D teeth tab change it. Kept free of runtime imports so `node --test` can run it with Node alone.
 */

/** "present": in the mouth, "implant": replaced by one, "missing": extracted or lost, "absent": never erupted. */
export type ToothStatus = "present" | "implant" | "missing" | "absent";

export const TOOTH_FINDINGS = ["caries", "filled", "rootCanal", "crown"] as const;
export type ToothFinding = (typeof TOOTH_FINDINGS)[number];

/** How far a tooth has come out of the bone, as its depth says. */
export const ERUPTIONS = ["full", "partial", "impacted"] as const;
export type Eruption = (typeof ERUPTIONS)[number];

/** The usual positions of a wisdom tooth, by its tilt towards the midline in degrees. */
export const WISDOM_ANGLES = { vertical: 0, mesial: 45, horizontal: 88, distal: -35 } as const;

export interface ToothState extends Record<ToothFinding, boolean> {
  /** FDI, e.g. 36. */
  number: number;
  status: ToothStatus;
  /** Degrees, positive towards the midline. */
  mesialTilt: number;
  /** Degrees, positive towards the cheek or lip. */
  buccalTilt: number;
  /** In the bone, in tenths of a millimetre. */
  depth: number;
  notes: string;
}

/** The limits of teeth.rs. */
export const MAX_MESIAL_TILT = 90;
export const MAX_BUCCAL_TILT = 45;
export const MAX_TOOTH_DEPTH = 140;
export const MAX_TOOTH_NOTES = 1000;

/** The depth recorded for each eruption, and the depth from which a tooth counts as it. */
const ERUPTION_DEPTHS: Record<Eruption, number> = { full: 0, partial: 36, impacted: 95 };
const PARTIAL_FROM = 20;
const IMPACTED_FROM = 60;

const DEPTH_UNITS_PER_MM = 10;
const WISDOM_POSITION = 8;

const IN_PLACE = { mesialTilt: 0, buccalTilt: 0, depth: 0 };
const NO_FINDINGS = { caries: false, filled: false, rootCanal: false, crown: false };

export const WISDOM_TEETH: readonly Tooth[] = ([1, 2, 3, 4] as const).map((quadrant) => ({ quadrant, position: WISDOM_POSITION }));

export const toothNumber = ({ quadrant, position }: Tooth): number => quadrant * 10 + position;

export const toothOfNumber = (number: number): Tooth => ({
  quadrant: Math.floor(number / 10) as Tooth["quadrant"],
  position: number % 10,
});

export const isWisdomTooth = (number: number): boolean => toothOfNumber(number).position === WISDOM_POSITION;

/** A tooth nothing is recorded about. */
export function healthyTooth(number: number): ToothState {
  return { number, status: "present", ...NO_FINDINGS, ...IN_PLACE, notes: "" };
}

/** Whether there is neither the tooth nor an implant in its place. */
export function isGone(tooth: ToothState | undefined): boolean {
  return tooth?.status === "missing" || tooth?.status === "absent";
}

export const depthInMillimetres = (tooth: ToothState): number => tooth.depth / DEPTH_UNITS_PER_MM;

export const findingsOf = (tooth: ToothState): ToothFinding[] => TOOTH_FINDINGS.filter((finding) => tooth[finding]);

export function eruptionOf(tooth: ToothState): Eruption {
  if (tooth.depth >= IMPACTED_FROM) return "impacted";
  return tooth.depth >= PARTIAL_FROM ? "partial" : "full";
}

/** Whether anything is recorded that a reset would clear. */
export function isRecorded(tooth: ToothState): boolean {
  const healthy = healthyTooth(tooth.number);
  return (Object.keys(healthy) as (keyof ToothState)[]).some((field) => tooth[field] !== healthy[field]);
}

/** Records a status, which leaves no findings and no position; the same one again takes it back. */
export function withStatus(tooth: ToothState, status: ToothStatus): ToothState {
  if (tooth.status === status) return { ...tooth, status: "present" };
  return { ...tooth, status, ...NO_FINDINGS, ...IN_PLACE };
}

/** A tooth in the mouth with nothing wrong. */
export function withoutFindings(tooth: ToothState): ToothState {
  return { ...tooth, status: "present", ...NO_FINDINGS };
}

/** A fully erupted tooth also stands straight. */
export function withEruption(tooth: ToothState, eruption: Eruption): ToothState {
  const position = eruption === "full" ? IN_PLACE : { depth: ERUPTION_DEPTHS[eruption] };
  return { ...tooth, status: "present", ...position };
}
