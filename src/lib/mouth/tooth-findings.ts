import { Color, MathUtils } from "three";
import type { ToothState } from "@/lib/tooth-state";
import type { Surface } from "./tooth-geometry.ts";
import type { ToothSize } from "./tooth-sizes.ts";

/** How often the triangles round a finding are split in four, for a fine edge. */
const SPLITS = 2;
const GRADIENT_STEP = 0.05;

/** A colour at a distance from the middle of a finding. */
interface Shade {
  at: number;
  color: Color;
}

/** Decay, from its middle outwards; the last one fades into the enamel. */
const DECAY_SHADES: Shade[] = [
  { at: 0.3, color: new Color("#2a1a11") },
  { at: 0.75, color: new Color("#4a2e1b") },
  { at: 1.02, color: new Color("#85603d") },
  { at: 1.25, color: new Color("#cdb48c") },
];
/** A filling: the same metal all over, with a thin dark line where it meets the enamel. */
const FILLING_SHADES: Shade[] = [
  { at: 0.84, color: new Color("#9fb0b9") },
  { at: 0.95, color: new Color("#56646c") },
  { at: 1.03, color: new Color("#8b8f8c") },
];

/** The distance from the middle of a finding, as a multiple of its radius. */
type Distance = (x: number, y: number, z: number) => number;

/** A finding that changes a part of the crown's surface. */
interface Patch {
  distance: Distance;
  /** Nothing changes farther out than this. */
  reach: number;
  shades: Shade[];
  /** How far the surface sinks in, in millimetres. */
  depth: number;
  /** The wall runs from its edge to its floor. */
  edge: number;
  floor: number;
  /** The triangles made of another material than enamel, and how far they reach. */
  part: "decay" | "filling";
  partReach: number;
}

/** Waves that make an outline uneven, about -1 to 1. */
function unevenness(x: number, y: number, z: number): number {
  return 0.65 * Math.sin(1.9 * x + 1.1 * y + 0.7) * Math.cos(1.7 * z - 0.9 * y) + 0.35 * Math.sin(4.3 * x - 3.7 * z + 2.9 * y);
}

const isBackTooth = ({ kind }: ToothSize) => kind === "molar" || kind === "premolar";

/** How deep in the grooves of a back tooth a height is, 0 to 1. */
const grooveAt = (size: ToothSize, y: number) => MathUtils.clamp((size.height - y - 1.2) / 2, 0, 1);

/** Limits a distance to the side that the findings are on: the biting surface of a back tooth, the front of the others. */
function onVisibleSide(size: ToothSize, distance: Distance): Distance {
  const isHidden = (y: number, z: number) => (isBackTooth(size) ? y < size.height * 0.4 : z < 0);
  return (x, y, z) => (isHidden(y, z) ? Infinity : Math.max(0, distance(x, y, z)));
}

function decayOf(size: ToothSize): Patch {
  const back = isBackTooth(size);
  const radius = size.width * (back ? 0.16 : 0.14);
  const [middleX, middleY] = [-size.width * (back ? 0.14 : 0.06), size.height * 0.42];
  const distance = onVisibleSide(size, (x, y, z) => {
    const across = back ? Math.hypot((x - middleX) / 1.25, z + 0.3) : Math.hypot(x - middleX, (y - middleY) / 1.15);
    return across / radius + 0.2 * unevenness(x, y, z) - (back ? 0.25 * grooveAt(size, y) : 0);
  });
  return { distance, reach: 1.9, shades: DECAY_SHADES, depth: radius * (back ? 0.85 : 0.6), edge: 1.05, floor: 0.45, part: "decay", partReach: 1.2 };
}

/** Smooth, as a doctor shapes it; on a back tooth it runs out into the grooves. */
function fillingOf(size: ToothSize): Patch {
  const back = isBackTooth(size);
  const radius = size.width * (back ? 0.2 : 0.15);
  const [middleX, middleY] = [size.width * (back ? 0.1 : 0.2), size.height * 0.42];
  const distance = onVisibleSide(size, (x, y, z) => {
    const [across, along] = back ? [(x - middleX) / 1.2, z + 0.3] : [x - middleX, (y - middleY) / 1.3];
    const lobes = back ? 1 + 0.14 * Math.cos(4 * Math.atan2(along, across)) : 1;
    return Math.hypot(across, along) / (radius * lobes);
  });
  return { distance, reach: 1.15, shades: FILLING_SHADES, depth: 0.16, edge: 1, floor: 0.86, part: "filling", partReach: 0.97 };
}

function shadeAt({ shades, reach }: Patch, enamel: Color, distance: number): Color {
  const all = [...shades, { at: reach, color: enamel }];
  const next = all.findIndex(({ at }) => distance < at);
  if (next < 1) return next ? enamel : all[0].color;
  const [from, to] = [all[next - 1], all[next]];
  return from.color.clone().lerp(to.color, MathUtils.smoothstep(distance, from.at, to.at));
}

/** The crown with the patch: its surface sinks in and changes colour. */
function patched(surface: Surface, patch: Patch): Surface {
  const { distance, reach, depth, edge, floor, part, partReach } = patch;
  const positions = [...surface.positions];
  const normals = [...surface.normals];
  const colors = [...surface.colors];
  const at = (vertex: number) => distance(positions[vertex * 3], positions[vertex * 3 + 1], positions[vertex * 3 + 2]);

  const middles = new Map<string, number>();
  function middle(a: number, b: number): number {
    const key = a < b ? `${a} ${b}` : `${b} ${a}`;
    const known = middles.get(key);
    if (known !== undefined) return known;
    const vertex = positions.length / 3;
    for (const values of [positions, normals, colors]) {
      for (let axis = 0; axis < 3; axis++) values.push((values[a * 3 + axis] + values[b * 3 + axis]) / 2);
    }
    middles.set(key, vertex);
    return vertex;
  }

  const crown: number[] = [];
  const inside: number[] = [];
  function split(a: number, b: number, c: number, times: number) {
    const nearest = Math.min(at(a), at(b), at(c));
    if (nearest > reach || !times) {
      (nearest < partReach ? inside : crown).push(a, b, c);
      return;
    }
    const [ab, bc, ca] = [middle(a, b), middle(b, c), middle(c, a)];
    for (const [d, e, f] of [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]) split(d, e, f, times - 1);
  }
  for (let i = 0; i < surface.crown.length; i += 3) split(surface.crown[i], surface.crown[i + 1], surface.crown[i + 2], SPLITS);

  const sunk = (x: number, y: number, z: number) => depth * (1 - MathUtils.smoothstep(distance(x, y, z), floor, edge));
  for (const vertex of new Set([...crown, ...inside])) {
    const from = at(vertex);
    if (from > reach) continue;
    const start = vertex * 3;
    const [x, y, z] = positions.slice(start, start + 3);
    const normal = normals.slice(start, start + 3);
    const sink = sunk(x, y, z);
    const slope = [sunk(x + GRADIENT_STEP, y, z), sunk(x, y + GRADIENT_STEP, z), sunk(x, y, z + GRADIENT_STEP)].map(
      (next) => (next - sink) / GRADIENT_STEP,
    );
    const outward = slope.reduce((sum, value, axis) => sum + value * normal[axis], 0);
    const tilted = normal.map((value, axis) => value + slope[axis] - outward * value);
    const length = Math.hypot(...tilted);
    const color = shadeAt(patch, new Color().fromArray(colors, start), from).toArray();
    for (let axis = 0; axis < 3; axis++) {
      positions[start + axis] -= normal[axis] * sink;
      normals[start + axis] = tilted[axis] / length;
      colors[start + axis] = color[axis];
    }
  }
  return { ...surface, positions, normals, colors, crown, [part]: inside };
}

/** Where the wall of decay beside a filling begins and ends, by the distance from the filling's middle. */
const WALL_AT_FILLING = { top: 1.1, foot: 1.5 };

/** The same tooth with its decay and its filling. Where both meet, the filling stays whole and the decay goes up to it. */
export function withFindings(surface: Surface, size: ToothSize, { caries, filled }: Pick<ToothState, "caries" | "filled">): Surface {
  const filling = fillingOf(size);
  const decay = decayOf(size);
  const filledSurface = filled ? patched(surface, filling) : surface;
  if (!caries) return filledSurface;
  const besideFilling: Distance = (x, y, z) => {
    const fromFilling = MathUtils.mapLinear(filling.distance(x, y, z), WALL_AT_FILLING.top, WALL_AT_FILLING.foot, decay.edge, decay.floor);
    return Math.max(decay.distance(x, y, z), fromFilling);
  };
  return patched(filledSurface, filled ? { ...decay, distance: besideFilling } : decay);
}
