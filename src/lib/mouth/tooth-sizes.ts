import type { ToothState } from "@/lib/tooth-state";

/**
 * The teeth of the 3D model of a mouth (src/lib/mouth/mouth-scene.ts), with typical sizes: the model shows what is
 * recorded about each tooth, not the patient's real anatomy. All lengths are in millimetres.
 */

/** The upper or the lower teeth. */
export type Jaw = "upper" | "lower";

export const JAWS: readonly Jaw[] = ["upper", "lower"];

export type ToothKind = "incisor" | "canine" | "premolar" | "molar";

export interface ToothSize {
  kind: ToothKind;
  /** Along the arch. */
  width: number;
  /** Of the crown. */
  height: number;
  /** From the cheek to the tongue. */
  thickness: number;
  rootLength: number;
  /** A premolar with two roots. */
  twoRoots?: boolean;
  /** A premolar whose inner cusp is much lower than the outer one. */
  lowInnerCusp?: boolean;
  /** A molar with a fifth cusp. */
  fiveCusps?: boolean;
  /** A wisdom tooth: its roots stand closer together. */
  wisdom?: boolean;
}

/** From the midline: positions 1 to 8. */
export const TOOTH_SIZES: Record<Jaw, ToothSize[]> = {
  upper: [
    { kind: "incisor", width: 8.6, height: 10.5, thickness: 7, rootLength: 13 },
    { kind: "incisor", width: 6.7, height: 9.2, thickness: 6, rootLength: 13 },
    { kind: "canine", width: 7.7, height: 10, thickness: 8, rootLength: 15.5 },
    { kind: "premolar", width: 7.1, height: 8.4, thickness: 9.2, rootLength: 13.5, twoRoots: true },
    { kind: "premolar", width: 6.9, height: 8.2, thickness: 9, rootLength: 13.5 },
    { kind: "molar", width: 10.4, height: 7.5, thickness: 11.2, rootLength: 12.5 },
    { kind: "molar", width: 9.6, height: 7.2, thickness: 11, rootLength: 11.5 },
    { kind: "molar", width: 8.7, height: 6.7, thickness: 10, rootLength: 10.5, wisdom: true },
  ],
  lower: [
    { kind: "incisor", width: 5.4, height: 8.8, thickness: 6, rootLength: 12 },
    { kind: "incisor", width: 5.9, height: 9.2, thickness: 6.3, rootLength: 13 },
    { kind: "canine", width: 7, height: 10.6, thickness: 7.6, rootLength: 15 },
    { kind: "premolar", width: 7.1, height: 8.6, thickness: 7.7, rootLength: 13.5, lowInnerCusp: true },
    { kind: "premolar", width: 7.2, height: 8.1, thickness: 8.2, rootLength: 14 },
    { kind: "molar", width: 11.2, height: 7.5, thickness: 10.5, rootLength: 13.5, fiveCusps: true },
    { kind: "molar", width: 10.6, height: 7.1, thickness: 10.3, rootLength: 12.5 },
    { kind: "molar", width: 10, height: 6.8, thickness: 9.6, rootLength: 10.5, wisdom: true },
  ],
};

/** The recorded state of each tooth by its FDI number; a tooth that is not listed is healthy and in its place. */
export type Mouth = ReadonlyMap<number, ToothState>;
