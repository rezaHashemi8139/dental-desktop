import type { BufferGeometry } from "three";
import { mergeGeometries } from "three/examples/jsm/utils/BufferGeometryUtils.js";
import { gridGeometry } from "./tooth-geometry.ts";
import { clamp, rootCentre, rootsOf, rootTaper, type Root } from "./tooth-shape.ts";
import type { Jaw, ToothSize } from "./tooth-sizes.ts";

/** One thread of a root's nerves. Places along the root are shares of its length: 0 at the neck, 1 at the tip. */
interface Strand {
  from: number;
  to: number;
  /** In millimetres; it thins out to `THIN_END` of this. */
  radius: number;
  /** The direction round the root in which it runs, in radians. */
  angle: number;
  /** How far towards the root's surface it gets (0 to 1), from the middle where it starts. */
  spread: number;
}

const STRANDS: readonly Strand[] = [
  { from: -0.06, to: 0.94, radius: 0.46, angle: 0, spread: 0 },
  { from: 0.04, to: 0.86, radius: 0.27, angle: 0.7, spread: 0.5 },
  { from: 0.08, to: 0.8, radius: 0.27, angle: 3.7, spread: 0.52 },
  { from: 0.2, to: 0.46, radius: 0.18, angle: 2.4, spread: 0.68 },
  { from: 0.32, to: 0.6, radius: 0.18, angle: 5.4, spread: 0.68 },
  { from: 0.48, to: 0.74, radius: 0.15, angle: 1.9, spread: 0.66 },
];
const THIN_END = 0.25;
/** The nerves of all roots meet in the middle of the tooth, and part over this many millimetres below the neck. */
const CHAMBER_DEPTH = 2.8;
/** How far a strand winds from side to side, as a share of the root's radius. */
const WAVE = 0.1;
const WAVES = 17;
const RINGS = 36;
const SIDES = 7;

function strandGeometry(root: Root, { from, to, radius, angle, spread }: Strand): BufferGeometry {
  const positions: number[] = [];
  for (let ring = 0; ring <= RINGS; ring++) {
    const along = ring / RINGS;
    const down = from + (to - from) * along;
    const y = -down * root.length;
    const inRoot = clamp(down, 0, 1);
    const parted = clamp(-y / CHAMBER_DEPTH, 0, 1);
    const [centreX, centreZ] = rootCentre(root, inRoot);
    const wave = WAVE * Math.sin(inRoot * WAVES + angle);
    const reach = spread * Math.sin((along * Math.PI) / 2);
    const taper = rootTaper(inRoot);
    const x = parted * (centreX + root.radiusX * taper * (reach * Math.cos(angle) + wave));
    const z = parted * (centreZ + root.radiusZ * taper * (reach * Math.sin(angle) + wave));
    const thickness = radius * (1 - (1 - THIN_END) * along);
    for (let side = 0; side <= SIDES; side++) {
      const turn = (side / SIDES) * Math.PI * 2;
      positions.push(x + Math.cos(turn) * thickness, y, z + Math.sin(turn) * thickness);
    }
  }
  return gridGeometry(positions, RINGS, SIDES);
}

/** The nerves inside the roots of a kind of tooth, branching from its middle down to each tip. */
export function nerveGeometry(size: ToothSize, jaw: Jaw): BufferGeometry {
  return mergeGeometries(rootsOf(size, jaw).flatMap((root) => STRANDS.map((strand) => strandGeometry(root, strand))));
}
