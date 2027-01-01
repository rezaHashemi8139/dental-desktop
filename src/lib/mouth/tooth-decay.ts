import { Color, MathUtils } from "three";
import type { Surface } from "./tooth-geometry.ts";
import type { ToothSize } from "./tooth-sizes.ts";

/** How often the triangles round the cavity are split in four, for a fine edge. */
const SPLITS = 2;
/** How far the discoloured enamel reaches, as a multiple of the cavity's radius. */
const STAIN_REACH = 1.9;
/** The cavity's wall runs from its edge to its floor, as shares of its radius. */
const EDGE = 1.05;
const FLOOR = 0.45;
/** Closer than this the surface is rough; farther out it shines like enamel. */
const ROUGH = 1.2;
const GRADIENT_STEP = 0.05;

/** From the middle of the cavity outwards, by the distance in radiuses. The last one fades into the enamel. */
const STAINS = [
  { at: 0.3, color: new Color("#2a1a11") },
  { at: 0.75, color: new Color("#4a2e1b") },
  { at: 1.02, color: new Color("#85603d") },
  { at: 1.25, color: new Color("#cdb48c") },
];

interface Cavity {
  /** The distance from its middle in radiuses, with an uneven outline. */
  distance: (x: number, y: number, z: number) => number;
  /** In millimetres. */
  depth: number;
}

/** Waves that make the outline uneven, about -1 to 1. */
function unevenness(x: number, y: number, z: number): number {
  return 0.65 * Math.sin(1.9 * x + 1.1 * y + 0.7) * Math.cos(1.7 * z - 0.9 * y) + 0.35 * Math.sin(4.3 * x - 3.7 * z + 2.9 * y);
}

/** The cavity of a kind of tooth: in the grooves of a back tooth, on the front of the others. */
function cavityOf(size: ToothSize): Cavity {
  const onTop = size.kind === "molar" || size.kind === "premolar";
  const radius = size.width * (onTop ? 0.16 : 0.14);
  const [middleX, middleY] = [onTop ? -size.width * 0.14 : -size.width * 0.06, size.height * 0.42];
  // Seen from above for a back tooth, from the front for the others.
  const distance = (x: number, y: number, z: number) => {
    const across = onTop ? Math.hypot((x - middleX) / 1.25, z + 0.3) : Math.hypot(x - middleX, (y - middleY) / 1.15);
    const groove = onTop ? MathUtils.clamp((size.height - y - 1.2) / 2, 0, 1) * 0.25 : 0;
    return across / radius + 0.2 * unevenness(x, y, z) - groove;
  };
  const isHidden = (y: number, z: number) => (onTop ? y < size.height * 0.4 : z < 0);
  return {
    distance: (x, y, z) => (isHidden(y, z) ? Infinity : Math.max(0, distance(x, y, z))),
    depth: radius * (onTop ? 0.85 : 0.6),
  };
}

function stain(color: Color, distance: number): Color {
  const stains = [...STAINS, { at: STAIN_REACH, color }];
  const next = stains.findIndex(({ at }) => distance < at);
  if (next < 1) return next ? color : stains[0].color;
  const [from, to] = [stains[next - 1], stains[next]];
  return from.color.clone().lerp(to.color, MathUtils.smoothstep(distance, from.at, to.at));
}

/** The same tooth with a cavity: its surface sinks in, and the enamel round it is discoloured. */
export function decayed(surface: Surface, size: ToothSize): Surface {
  const { distance, depth } = cavityOf(size);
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
  const decay: number[] = [];
  function split(a: number, b: number, c: number, times: number) {
    const nearest = Math.min(at(a), at(b), at(c));
    if (nearest > STAIN_REACH || !times) {
      (nearest < ROUGH ? decay : crown).push(a, b, c);
      return;
    }
    const [ab, bc, ca] = [middle(a, b), middle(b, c), middle(c, a)];
    for (const [d, e, f] of [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]) split(d, e, f, times - 1);
  }
  for (let i = 0; i < surface.crown.length; i += 3) split(surface.crown[i], surface.crown[i + 1], surface.crown[i + 2], SPLITS);

  const sunk = (x: number, y: number, z: number) => depth * (1 - MathUtils.smoothstep(distance(x, y, z), FLOOR, EDGE));
  for (const vertex of new Set([...crown, ...decay])) {
    const from = at(vertex);
    if (from > STAIN_REACH) continue;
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
    const color = stain(new Color().fromArray(colors, start), from).toArray();
    for (let axis = 0; axis < 3; axis++) {
      positions[start + axis] -= normal[axis] * sink;
      normals[start + axis] = tilted[axis] / length;
      colors[start + axis] = color[axis];
    }
  }
  return { positions, normals, colors, crown, decay, root: surface.root };
}
