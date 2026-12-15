/** A quadrant of the mouth, numbered as in FDI: 1 upper right, 2 upper left, 3 lower left, 4 lower right (the patient's sides). */
export type Quadrant = 1 | 2 | 3 | 4;

export const QUADRANTS: readonly Quadrant[] = [1, 2, 3, 4];

/** A permanent tooth: its quadrant and its place counted from the midline. */
export interface Tooth {
  quadrant: Quadrant;
  position: number;
}

/** Separates the FDI codes of a treatment's teeth, e.g. "11,12,21". */
const TOOTH_SEPARATOR = ",";
const FDI_CODE = /^([1-4])([1-8])$/;

/** The FDI code of a tooth, e.g. "36". */
export function toothCode({ quadrant, position }: Tooth): string {
  return `${quadrant}${position}`;
}

/**
 * The teeth a treatment's tooth field names: FDI codes such as "36" or "11,12,21",
 * [] when empty, or null for anything else (e.g. free text from older versions).
 */
export function parseTeeth(value: string): Tooth[] | null {
  const text = value.trim();
  if (!text) return [];
  const teeth: Tooth[] = [];
  for (const code of text.split(TOOTH_SEPARATOR)) {
    const match = FDI_CODE.exec(code.trim());
    if (!match) return null;
    teeth.push({ quadrant: Number(match[1]) as Quadrant, position: Number(match[2]) });
  }
  return teeth;
}

/** The tooth field for these teeth, ordered by quadrant and then from the midline. */
export function formatTeeth(teeth: Tooth[]): string {
  return teeth
    .map(toothCode)
    .sort()
    .join(TOOTH_SEPARATOR);
}

export function isUpper(quadrant: Quadrant): boolean {
  return quadrant <= 2;
}

/** Whether the quadrant is on the patient's right. */
export function isPatientRight(quadrant: Quadrant): boolean {
  return quadrant === 1 || quadrant === 4;
}
