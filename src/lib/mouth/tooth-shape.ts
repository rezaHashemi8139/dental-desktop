import type { Jaw, ToothSize } from "./tooth-sizes.ts";

/**
 * The shape of a tooth as a signed distance: negative inside it, positive outside. x runs along the arch, y up
 * from the neck (0) to the biting edge (the roots are below 0) and z towards the cheek.
 */
export type ToothShape = (x: number, y: number, z: number) => number;

/** A cusp's place and height. */
type Cusp = [x: number, z: number, y: number];

export interface Root {
  start: [x: number, z: number];
  tip: [x: number, z: number];
  length: number;
  radiusX: number;
  radiusZ: number;
  /** How far the tip bends along the arch. */
  bend: number;
}

const { PI, abs, hypot, max, min, sin, sqrt } = Math;

export function clamp(value: number, low: number, high: number): number {
  return min(max(value, low), high);
}

/** The smaller of two distances, with the edge between them rounded over `radius`. */
function smoothMin(a: number, b: number, radius: number): number {
  const blend = max(radius - abs(a - b), 0) / radius;
  return min(a, b) - blend * blend * radius * 0.25;
}

function smoothMax(a: number, b: number, radius: number): number {
  return -smoothMin(-a, -b, radius);
}

const isFront = ({ kind }: ToothSize) => kind === "incisor" || kind === "canine";

/** The share of the crown's width left at the neck. */
function neckShare({ kind }: ToothSize): number {
  if (kind === "molar") return 0.8;
  return kind === "incisor" ? 0.68 : 0.72;
}

/** The exponent of the crown's outline seen from above: 2 is an ellipse, more is squarer. */
function outlineExponent({ kind }: ToothSize): number {
  if (kind === "molar") return 2.9;
  return kind === "premolar" ? 2.25 : 2.2;
}

function cusps(size: ToothSize, jaw: Jaw): Cusp[] {
  const { kind, height } = size;
  const halfWidth = size.width / 2;
  const halfThickness = size.thickness / 2;
  if (kind === "premolar") {
    const innerDrop = size.lowInnerCusp ? 2.3 : jaw === "upper" ? 0.5 : 0.8;
    return [
      [-0.2, halfThickness * 0.5, height],
      [-0.5, -halfThickness * 0.52, height - innerDrop],
    ];
  }
  if (kind !== "molar") return [];
  if (jaw === "upper") {
    return [
      [-halfWidth * 0.46, halfThickness * 0.5, height],
      [halfWidth * 0.46, halfThickness * 0.48, height - 0.25],
      [-halfWidth * 0.4, -halfThickness * 0.5, height - 0.05],
      [halfWidth * 0.5, -halfThickness * 0.52, height - (size.wisdom ? 1.5 : 0.8)],
    ];
  }
  return [
    [-halfWidth * 0.5, halfThickness * 0.5, height - 0.1],
    [halfWidth * 0.12, halfThickness * 0.52, height - 0.15],
    [-halfWidth * 0.46, -halfThickness * 0.5, height],
    [halfWidth * 0.44, -halfThickness * 0.5, height - 0.1],
    size.fiveCusps
      ? [halfWidth * 0.68, halfThickness * 0.22, height - 0.6]
      : [halfWidth * 0.55, halfThickness * 0.45, height - 0.2],
  ];
}

/** Half the crown's width and thickness at the neck. */
function neckOf(size: ToothSize): [width: number, thickness: number] {
  return [(size.width / 2) * neckShare(size), (size.thickness / 2) * (size.kind === "molar" ? 0.84 : 0.86)];
}

export function rootsOf(size: ToothSize, jaw: Jaw): Root[] {
  const { kind, rootLength } = size;
  const [neckWidth, neckThickness] = neckOf(size);
  const halfWidth = size.width / 2;
  const halfThickness = size.thickness / 2;
  if (kind === "molar" && jaw === "upper") {
    const spread = size.wisdom ? 0.45 : 1;
    return [
      {
        start: [-halfWidth * 0.42, halfThickness * 0.42],
        tip: [-halfWidth * (0.42 + 0.22 * spread), halfThickness * (0.42 + 0.28 * spread)],
        length: rootLength,
        radiusX: halfWidth * 0.36,
        radiusZ: halfThickness * 0.36,
        bend: 0.5,
      },
      {
        start: [halfWidth * 0.42, halfThickness * 0.4],
        tip: [halfWidth * (0.42 + 0.2 * spread), halfThickness * (0.4 + 0.2 * spread)],
        length: rootLength * 0.94,
        radiusX: halfWidth * 0.33,
        radiusZ: halfThickness * 0.32,
        bend: -0.4,
      },
      {
        start: [0, -halfThickness * 0.42],
        tip: [halfWidth * 0.05, -halfThickness * (0.42 + 0.5 * spread)],
        length: rootLength * 1.04,
        radiusX: halfWidth * 0.42,
        radiusZ: halfThickness * 0.38,
        bend: 0,
      },
    ];
  }
  if (kind === "molar") {
    const spread = size.wisdom ? 0.2 : 1;
    return [
      {
        start: [-halfWidth * 0.46, 0],
        tip: [-halfWidth * (0.46 + 0.16 * spread), 0],
        length: rootLength,
        radiusX: halfWidth * 0.34,
        radiusZ: halfThickness * 0.68,
        bend: 1.3,
      },
      {
        start: [halfWidth * 0.44, 0],
        tip: [halfWidth * (0.44 + 0.22 * spread), 0],
        length: rootLength * 0.95,
        radiusX: halfWidth * 0.33,
        radiusZ: halfThickness * 0.6,
        bend: size.wisdom ? 1.6 : 0.5,
      },
    ];
  }
  if (size.twoRoots) {
    return [
      {
        start: [0, halfThickness * 0.4],
        tip: [0.4, halfThickness * 0.52],
        length: rootLength,
        radiusX: halfWidth * 0.6,
        radiusZ: halfThickness * 0.42,
        bend: 0.4,
      },
      {
        start: [0, -halfThickness * 0.4],
        tip: [0.4, -halfThickness * 0.5],
        length: rootLength * 0.97,
        radiusX: halfWidth * 0.56,
        radiusZ: halfThickness * 0.4,
        bend: 0.4,
      },
    ];
  }
  return [
    {
      start: [0, 0],
      tip: [0.2, kind === "incisor" ? -0.3 : 0],
      length: rootLength,
      radiusX: neckWidth * 0.97,
      radiusZ: neckThickness * 0.96,
      bend: 0.7,
    },
  ];
}

/** The height of the biting surface over a point of the crown. */
function bitingSurface(size: ToothSize, jaw: Jaw): (x: number, z: number) => number {
  const { kind, height } = size;
  const halfWidth = size.width / 2;
  if (kind === "incisor") {
    return (x) => height - 0.7 * (abs(x) / halfWidth) ** 5 - (x > 0 ? 0.5 * (x / halfWidth) ** 3 : 0);
  }
  if (kind === "canine") return (x) => height - 0.62 * (sqrt((x + 0.3) ** 2 + 0.35) - 0.59);
  const tips = cusps(size, jaw);
  return (x, z) =>
    tips.reduce((surface, [cuspX, cuspZ, top]) => {
      const distance = hypot(x - cuspX, z - cuspZ);
      return smoothMax(surface, top - 0.82 * (sqrt(distance * distance + 0.8) - 0.89), 0.55);
    }, -9);
}

/** The middle of a root at a share (0 to 1) of its length. */
export function rootCentre({ start, tip, bend }: Root, down: number): [x: number, z: number] {
  return [start[0] + (tip[0] - start[0]) * down + bend * down ** 3, start[1] + (tip[1] - start[1]) * down];
}

/** The share of a root's radius that is left there. */
export function rootTaper(down: number): number {
  return sqrt(max(0, 1 - down ** 1.55)) * 0.93 + 0.07 * (1 - down);
}

/** The distance to a root, for a point below the crown. */
function rootDistance(root: Root, x: number, y: number, z: number): number {
  const down = clamp(-y / root.length, 0, 1);
  const [centreX, centreZ] = rootCentre(root, down);
  const radius = min(root.radiusX, root.radiusZ);
  const fromCentre = hypot((x - centreX) / root.radiusX, (z - centreZ) / root.radiusZ) * radius;
  return y < -root.length ? hypot(fromCentre, -y - root.length) : fromCentre - radius * rootTaper(down);
}

export function toothShape(size: ToothSize, jaw: Jaw): ToothShape {
  const { kind, height } = size;
  const front = isFront(size);
  const halfWidth = size.width / 2;
  const halfThickness = size.thickness / 2;
  const [neckWidth, neckThickness] = neckOf(size);
  const exponent = outlineExponent(size);
  const surface = bitingSurface(size, jaw);
  const allRoots = rootsOf(size, jaw);
  /** Where the roots of a tooth with more than one part from each other. */
  const trunkLength = kind === "molar" ? 3.6 : 6;

  /** Half the crown's thickness at a height (0 to 1), and how far its middle is towards the cheek there. */
  function profile(up: number): [halfThickness: number, middle: number] {
    if (front) {
      const neck = halfThickness * (0.88 + 0.12 * min(1, up / 0.15));
      const blade = neck + (0.62 - neck) * up ** (kind === "canine" ? 0.95 : 0.72);
      const middle = halfThickness * (0.9 + 0.1 * min(1, up / 0.2)) - halfThickness * 0.62 * up ** 1.7 - blade;
      return [kind === "canine" ? blade + 0.35 * up : blade, middle];
    }
    let half = neckThickness + (halfThickness - neckThickness) * sin((PI / 2) * min(1, up / 0.35));
    if (up > 0.35) half *= 1 - 0.26 * ((up - 0.35) / 0.65) ** 1.6;
    return [half, jaw === "lower" ? -0.5 * up : 0];
  }

  function crownDistance(x: number, y: number, z: number): number {
    const up = clamp(y / height, 0, 1);
    let halfAcross = neckWidth + (halfWidth - neckWidth) * sin((PI / 2) * min(1, up / 0.68)) ** 0.9;
    if (!front && up > 0.68) halfAcross *= 1 - 0.13 * ((up - 0.68) / 0.32) ** 2;
    const [half, middle] = profile(up);
    const outline = (abs(x / halfAcross) ** exponent + abs((z - middle) / half) ** exponent) ** (1 / exponent);
    const sides = (outline - 1) * min(halfAcross, half);
    return max(smoothMax(sides, y - surface(x, z - middle), front ? 0.7 : 1.3), -y - 0.8);
  }

  function rootsDistance(x: number, y: number, z: number): number {
    const distance = allRoots.reduce((nearest, root) => smoothMin(nearest, rootDistance(root, x, y, z), 0.9), 99);
    if (allRoots.length === 1) return distance;
    const trunk = (hypot(x / neckWidth, z / neckThickness) - 1) * min(neckWidth, neckThickness);
    return smoothMin(distance, smoothMax(trunk, -y - trunkLength, 1.6), 1.4);
  }

  return (x, y, z) => {
    const crown = crownDistance(x, y, z);
    return y < 4 ? smoothMin(crown, max(rootsDistance(x, y, z), y - 1), 0.9) : crown;
  };
}
