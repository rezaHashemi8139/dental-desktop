import { TOOTH_SIZES, type Jaw, type Mouth } from "@/lib/mouth/tooth-sizes";
import { depthInMillimetres, isGone, toothNumber } from "@/lib/tooth-state";
import type { Quadrant } from "@/lib/teeth";

/**
 * The curve the teeth of a jaw stand on, half an ellipse seen from above, and what follows from it: where each
 * tooth stands and how the gum runs. A place on the curve is its distance from the midline along it, negative on
 * the patient's right. x runs to the patient's left and z to the front, in millimetres.
 */

const TEETH_PER_SIDE = 8;

/** How far the teeth lean out, in degrees, from the midline. */
const LABIAL_TILTS: Record<Jaw, number[]> = {
  upper: [13, 11, 5, -2, -2, -4, -5, -6],
  lower: [13, 11, 4, -4, -7, -11, -13, -14],
};

/** How far teeth reach past the others, from the midline. */
const HEIGHT_OFFSETS: Record<Jaw, number[]> = {
  upper: [1.6, 1.1, 1.5, 0, 0, 0, 0, 0],
  lower: [0.5, 0.4, 0.9, 0, 0, 0, 0, 0],
};

export interface ArchPoint {
  x: number;
  z: number;
  /** Which way is out of the mouth there. */
  outX: number;
  outZ: number;
}

interface CurveSample {
  distance: number;
  x: number;
  z: number;
  /** The direction out, not yet of length 1. */
  outX: number;
  outZ: number;
}

interface Arch {
  halfWidth: number;
  samples: CurveSample[];
  /** The middle of each tooth on the curve, from the midline. */
  centres: number[];
  /** The far side of the last tooth. */
  end: number;
}

const CURVE_SAMPLES = 400;
/** Neighbouring teeth overlap by this share of their width, so that they touch. */
const TOOTH_ROOM = 0.985;

function makeArch(jaw: Jaw, halfWidth: number, depth: number): Arch {
  const samples: CurveSample[] = [];
  let distance = 0;
  let previous = { x: 0, z: depth };
  for (let sample = 0; sample <= CURVE_SAMPLES; sample++) {
    const angle = ((sample / CURVE_SAMPLES) * Math.PI) / 2;
    const point = { x: halfWidth * Math.sin(angle), z: depth * Math.cos(angle) };
    distance += Math.hypot(point.x - previous.x, point.z - previous.z);
    samples.push({ distance, ...point, outX: depth * Math.sin(angle), outZ: halfWidth * Math.cos(angle) });
    previous = point;
  }
  const centres: number[] = [];
  let end = 0;
  for (const { width } of TOOTH_SIZES[jaw]) {
    centres.push(end + width / 2);
    end += width * TOOTH_ROOM;
  }
  return { halfWidth, samples, centres, end };
}

const ARCHES: Record<Jaw, Arch> = { upper: makeArch("upper", 28.5, 49), lower: makeArch("lower", 25.8, 46) };

/** The point of a jaw's curve at a place; past its end the curve runs straight back. */
export function archPoint(jaw: Jaw, place: number): ArchPoint {
  const { halfWidth, samples } = ARCHES[jaw];
  const side = place < 0 ? -1 : 1;
  const distance = Math.abs(place);
  const last = samples[samples.length - 1];
  if (distance >= last.distance) return { x: side * halfWidth, z: last.distance - distance, outX: side, outZ: 0 };

  const next = samples.findIndex((sample) => sample.distance > distance);
  const [from, to] = [samples[next - 1], samples[next]];
  const share = (distance - from.distance) / (to.distance - from.distance);
  const between = (key: keyof CurveSample) => from[key] + (to[key] - from[key]) * share;
  const length = Math.hypot(between("outX"), between("outZ"));
  return { x: side * between("x"), z: between("z"), outX: (side * between("outX")) / length, outZ: between("outZ") / length };
}

export interface ToothPlace extends ArchPoint {
  /** The height of the neck: the crown's biting edge is near 0. */
  neck: number;
  /** How far the tooth leans out, in degrees. */
  labialTilt: number;
}

/** Where a tooth stands. `side`: -1 on the patient's right, 1 on the left. Its height is counted from the biting edges. */
export function toothPlace(jaw: Jaw, position: number, side: number): ToothPlace {
  const index = position - 1;
  return {
    ...archPoint(jaw, ARCHES[jaw].centres[index] * side),
    neck: HEIGHT_OFFSETS[jaw][index] - TOOTH_SIZES[jaw][index].height - 0.15,
    labialTilt: LABIAL_TILTS[jaw][index],
  };
}

/** A tooth deeper than this (in millimetres) lies under a closed gum. */
const COVERED_FROM = 5.5;

type Opening = "tooth" | "covered" | "gone";

function openingOf(mouth: Mouth, number: number): Opening {
  const tooth = mouth.get(number);
  if (isGone(tooth)) return "gone";
  return tooth && depthInMillimetres(tooth) > COVERED_FROM ? "covered" : "tooth";
}

function quadrantOf(jaw: Jaw, side: number): Quadrant {
  if (jaw === "upper") return side < 0 ? 1 : 2;
  return side < 0 ? 4 : 3;
}

/** What the shape of a jaw's gum depends on: the gum needs no new one while this stays the same. */
export function gumKey(jaw: Jaw, mouth: Mouth): string {
  return [-1, 1]
    .flatMap((side) =>
      TOOTH_SIZES[jaw].map((_, index) => openingOf(mouth, toothNumber({ quadrant: quadrantOf(jaw, side), position: index + 1 }))),
    )
    .join();
}

/** The gum's edge at a place: its height and half its thickness. It rises between two teeth and closes over gaps. */
function gumEdge(jaw: Jaw, mouth: Mouth, place: number): { height: number; halfThickness: number } {
  const sizes = TOOTH_SIZES[jaw];
  const { centres } = ARCHES[jaw];
  const last = TEETH_PER_SIDE - 1;
  const side = place < 0 ? -1 : 1;
  const distance = Math.abs(place);
  const opening = (index: number, onSide = side) =>
    openingOf(mouth, toothNumber({ quadrant: quadrantOf(jaw, onSide), position: index + 1 }));
  const neckHeight = (index: number) =>
    HEIGHT_OFFSETS[jaw][index] - sizes[index].height + (jaw === "lower" && index > 2 ? 1.5 : 0);
  const halfRoom = (index: number) => sizes[index].width * 0.4925;

  let index = 0;
  while (index < last && distance > centres[index] + halfRoom(index)) index++;
  const fromCentre = Math.max(-1, Math.min(1, (distance - centres[index]) / halfRoom(index)));
  const inner = fromCentre < 0;
  const here = opening(index);
  const hasTooth = here === "tooth";
  // The next tooth on the side of the place: over the midline for the first one, none behind the last.
  const neighbour = inner ? Math.max(0, index - 1) : Math.min(last, index + 1);
  const neighbourHasTooth =
    inner && index === 0 ? opening(0, -side) === "tooth" : (inner || index < last) && opening(neighbour) === "tooth";

  let rise = -0.5;
  if (hasTooth && neighbourHasTooth) rise = index < 3 ? 3.1 : 2.4;
  else if (hasTooth || neighbourHasTooth) rise = 0.9;
  const middleHeight = neckHeight(index) + (hasTooth ? 0.7 : index === last ? -0.1 : -0.5);
  const sideHeight = (neckHeight(index) + neckHeight(neighbour)) / 2 + rise;

  const covered = here === "covered";
  const middleThickness = sizes[index].thickness / 2 + (hasTooth ? 1.15 : covered ? 3.4 : 0.2);
  const bulge = hasTooth && neighbourHasTooth ? 0.1 : covered && index === last && !inner ? 3 : 0;
  const sideThickness = (sizes[index].thickness + sizes[neighbour].thickness) / 4 + bulge;

  const towardsSide = Math.abs(fromCentre) ** 2.1;
  return {
    height: middleHeight + (sideHeight - middleHeight) * towardsSide,
    halfThickness: middleThickness + (sideThickness - middleThickness) * towardsSide,
  };
}

const GUM_LENGTH_STEPS = 260;
const GUM_ROUND_STEPS = 26;
/** The gum's lower end, out of sight. */
const GUM_BASE = -25;

/** The gum of a jaw as a surface: rows across it, from its outside over the edge to the inside. */
export function gumPoints(jaw: Jaw, mouth: Mouth): number[] {
  const up = jaw === "upper" ? -1 : 1;
  const { centres, end: lastTooth } = ARCHES[jaw];
  const sizes = TOOTH_SIZES[jaw];
  const end = lastTooth + (jaw === "lower" ? 17 : 4);
  const points: number[] = [];
  for (let step = 0; step <= GUM_LENGTH_STEPS; step++) {
    const place = -end + (2 * end * step) / GUM_LENGTH_STEPS;
    const distance = Math.abs(place);
    const edge = gumEdge(jaw, mouth, place);
    const { x, z, outX, outZ } = archPoint(jaw, place);
    // Both ends are rounded off.
    const intoEnd = Math.max(0, (distance - (end - 6)) / 6);
    const round = Math.sqrt(Math.max(0, 1 - intoEnd * intoEnd));
    const halfThickness = edge.halfThickness * Math.max(0.02, round);
    const top = edge.height - (1 - round) * 5;
    const nearest = centres.findIndex((centre, index) => distance < centre + sizes[index].width / 2 + 0.1);
    const tilt = LABIAL_TILTS[jaw][nearest < 0 ? TEETH_PER_SIDE - 1 : nearest] * (Math.PI / 180);
    const lean = Math.sin(tilt * 0.55 * (1 - Math.min(1, distance / 40)));
    for (let turn = 0; turn <= GUM_ROUND_STEPS; turn++) {
      const angle = (turn / GUM_ROUND_STEPS) * Math.PI;
      const height = GUM_BASE + (top - GUM_BASE) * Math.sin(angle) ** 0.3;
      const down = (top - height) / (top - GUM_BASE);
      const across = Math.cos(angle);
      const out =
        Math.sign(across) * Math.abs(across) ** 0.62 * (halfThickness + 1.6 * down * round) - lean * (top - height) * 0.8;
      points.push(x + outX * out, up * height, z + outZ * out);
    }
  }
  return points;
}

/** The triangles that join the gum's points, the same for every gum of a jaw. */
export function gumTriangles(jaw: Jaw): number[] {
  const perRow = GUM_ROUND_STEPS + 1;
  const triangles: number[] = [];
  for (let row = 0; row < GUM_LENGTH_STEPS; row++) {
    for (let column = 0; column < perRow; column++) {
      const here = row * perRow + column;
      const beside = row * perRow + ((column + 1) % perRow);
      const [ahead, aheadBeside] = [here + perRow, beside + perRow];
      if (jaw === "upper") triangles.push(here, beside, ahead, beside, aheadBeside, ahead);
      else triangles.push(here, ahead, beside, beside, ahead, aheadBeside);
    }
  }
  return triangles;
}

/** The end of a jaw's teeth, for the palate. */
export function archEnd(jaw: Jaw): number {
  return ARCHES[jaw].end;
}
