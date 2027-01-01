import { BufferAttribute, BufferGeometry, Color, Float32BufferAttribute } from "three";
import type { ToothState } from "@/lib/tooth-state";
import type { Jaw, ToothSize } from "./tooth-sizes.ts";
import { withFindings } from "./tooth-findings.ts";
import { clamp, toothShape } from "./tooth-shape.ts";

/** The material groups of a tooth's geometry. */
export const CROWN_GROUP = 0;
export const ROOT_GROUP = 1;
export const DECAY_GROUP = 2;
export const FILLING_GROUP = 3;

/** The distance between the points at which the shape is measured, in millimetres. */
const STEP = 0.42;
/** How far apart the shape is compared to find which way its surface faces. */
const NORMAL_STEP = 0.12;

const ENAMEL = new Color("#f7f2e6");
const NECK = new Color("#efdfbd");
const ROOT = new Color("#dcc08c");

/** The corners of a cell that each of its edges joins; the bits of a corner's number are its x, y and z. */
const CELL_EDGES = [
  ...[[0, 1], [2, 3], [4, 5], [6, 7]],
  ...[[0, 2], [1, 3], [4, 6], [5, 7]],
  ...[[0, 4], [1, 5], [2, 6], [3, 7]],
];

/** The colour of the surface at a height; `up` is how much it faces upwards. The grooves of the back teeth are darker. */
function surfaceColor(size: ToothSize, y: number, up: number): Color {
  if (y < 0) return NECK.clone().lerp(ROOT, clamp(-y / 1.2, 0, 1));
  const color = NECK.clone().lerp(ENAMEL, clamp(y / (size.height * 0.45), 0, 1));
  const chews = size.kind === "molar" || size.kind === "premolar";
  if (chews && y > size.height * 0.4 && up > 0.2) {
    color.multiplyScalar(1 - 0.3 * clamp((size.height - y - 0.5) / 2.4, 0, 1) * up);
  }
  return color;
}

/** A surface as lists: three numbers per vertex, three vertices per triangle. */
export interface Surface {
  positions: number[];
  normals: number[];
  colors: number[];
  crown: number[];
  root: number[];
  /** The inside of a cavity. */
  decay: number[];
  filling: number[];
}

/** The surface of a tooth's shape, found with "surface nets": one vertex in each cell of a grid that it crosses. */
export function toothSurface(size: ToothSize, jaw: Jaw): Surface {
  const shape = toothShape(size, jaw);
  const startX = -size.width / 2 - 2.6;
  const startY = -size.rootLength * 1.06 - 1.2;
  const startZ = -size.thickness / 2 - 3.6;
  const cellsX = Math.ceil((size.width + 5.6) / STEP);
  const cellsY = Math.ceil((size.height + 1.2 - startY) / STEP);
  const cellsZ = Math.ceil((size.thickness + 7) / STEP);
  // How far apart neighbouring points are in the list of distances.
  const alongY = cellsX + 1;
  const alongZ = alongY * (cellsY + 1);
  const corners = Array.from({ length: 8 }, (_, corner) => (corner & 1) + ((corner >> 1) & 1) * alongY + (corner >> 2) * alongZ);

  const distances = new Float32Array(alongZ * (cellsZ + 1));
  for (let z = 0; z <= cellsZ; z++)
    for (let y = 0; y <= cellsY; y++)
      for (let x = 0; x <= cellsX; x++)
        distances[x + alongY * y + alongZ * z] = shape(startX + x * STEP, startY + y * STEP, startZ + z * STEP);

  const surface: Surface = { positions: [], normals: [], colors: [], crown: [], root: [], decay: [], filling: [] };
  const vertices = new Int32Array(distances.length).fill(-1);

  /** Puts a vertex in the cell, in the middle of the points where the surface crosses its edges. */
  function addVertex(x: number, y: number, z: number) {
    const cell = x + alongY * y + alongZ * z;
    const inside = (corner: number) => distances[cell + corners[corner]] < 0;
    let [sumX, sumY, sumZ, crossings] = [0, 0, 0, 0];
    for (const [from, to] of CELL_EDGES) {
      if (inside(from) === inside(to)) continue;
      const start = distances[cell + corners[from]];
      const share = start / (start - distances[cell + corners[to]]);
      sumX += (from & 1) + ((to & 1) - (from & 1)) * share;
      sumY += ((from >> 1) & 1) + (((to >> 1) & 1) - ((from >> 1) & 1)) * share;
      sumZ += (from >> 2) + ((to >> 2) - (from >> 2)) * share;
      crossings++;
    }
    if (!crossings) return;

    const px = startX + (x + sumX / crossings) * STEP;
    const py = startY + (y + sumY / crossings) * STEP;
    const pz = startZ + (z + sumZ / crossings) * STEP;
    const nx = shape(px + NORMAL_STEP, py, pz) - shape(px - NORMAL_STEP, py, pz);
    const ny = shape(px, py + NORMAL_STEP, pz) - shape(px, py - NORMAL_STEP, pz);
    const nz = shape(px, py, pz + NORMAL_STEP) - shape(px, py, pz - NORMAL_STEP);
    const length = Math.hypot(nx, ny, nz) || 1;
    vertices[cell] = surface.positions.length / 3;
    surface.positions.push(px, py, pz);
    surface.normals.push(nx / length, ny / length, nz / length);
    surface.colors.push(...surfaceColor(size, py, ny / length).toArray());
  }

  /** Two triangles over the four cells round an edge of the grid, turned so that they face out of the tooth. */
  function addFace([a, b, c, d]: number[], turned: boolean) {
    if (Math.min(a, b, c, d) < 0) return;
    const height = [a, b, c, d].reduce((sum, vertex) => sum + surface.positions[vertex * 3 + 1], 0) / 4;
    const triangles = turned ? [a, c, b, a, d, c] : [a, b, c, a, c, d];
    (height > -0.1 ? surface.crown : surface.root).push(...triangles);
  }

  for (let z = 0; z < cellsZ; z++)
    for (let y = 0; y < cellsY; y++) for (let x = 0; x < cellsX; x++) addVertex(x, y, z);

  for (let z = 1; z < cellsZ; z++)
    for (let y = 1; y < cellsY; y++)
      for (let x = 1; x < cellsX; x++) {
        const cell = x + alongY * y + alongZ * z;
        const inside = distances[cell] < 0;
        for (const [next, u, v] of [
          [1, alongY, alongZ],
          [alongY, alongZ, 1],
          [alongZ, 1, alongY],
        ]) {
          if (inside === distances[cell + next] < 0) continue;
          addFace([vertices[cell], vertices[cell - u], vertices[cell - u - v], vertices[cell - v]], !inside);
        }
      }
  return surface;
}

function surfaceGeometry(surface: Surface): BufferGeometry {
  const geometry = new BufferGeometry();
  geometry.setAttribute("position", new Float32BufferAttribute(surface.positions, 3));
  geometry.setAttribute("normal", new Float32BufferAttribute(surface.normals, 3));
  geometry.setAttribute("color", new Float32BufferAttribute(surface.colors, 3));
  const groups = { [CROWN_GROUP]: surface.crown, [ROOT_GROUP]: surface.root, [DECAY_GROUP]: surface.decay, [FILLING_GROUP]: surface.filling };
  geometry.setIndex(Object.values(groups).flat());
  let start = 0;
  for (const [group, { length }] of Object.entries(groups)) {
    geometry.addGroup(start, length, Number(group));
    start += length;
  }
  geometry.computeBoundingSphere();
  return geometry;
}

/** The same surface as seen in a mirror across the tooth's middle. */
function mirrored(surface: Surface): Surface {
  const flipX = (values: number[]) => values.map((value, index) => (index % 3 === 0 ? -value : value));
  const flipTriangles = (indices: number[]) =>
    indices.map((_, index) => indices[index % 3 === 0 ? index : index % 3 === 1 ? index + 1 : index - 1]);
  return {
    positions: flipX(surface.positions),
    normals: flipX(surface.normals),
    colors: surface.colors,
    crown: flipTriangles(surface.crown),
    root: flipTriangles(surface.root),
    decay: flipTriangles(surface.decay),
    filling: flipTriangles(surface.filling),
  };
}

export interface ToothGeometry {
  normal: BufferGeometry;
  mirrored: BufferGeometry;
}

/** A kind of tooth, from its `toothSurface`, with what was found on it. */
export function toothGeometry(surface: Surface, size: ToothSize, findings: Pick<ToothState, "caries" | "filled">): ToothGeometry {
  const shown = withFindings(surface, size, findings);
  return { normal: surfaceGeometry(shown), mirrored: surfaceGeometry(mirrored(shown)) };
}

/** The screw of an implant, pointing down. */
export function implantGeometry(length: number, radius: number): BufferGeometry {
  const rings = 130;
  const sides = 28;
  const positions: number[] = [];
  for (let ring = 0; ring <= rings; ring++) {
    const down = ring / rings;
    const y = 0.6 - down * (length + 0.6);
    for (let side = 0; side <= sides; side++) {
      const angle = (side / sides) * Math.PI * 2;
      let r = radius * (1 - 0.35 * down * down);
      if (down > 0.1 && down < 0.97) {
        const thread = (((y / 1.1 + side / sides) % 1) + 1) % 1;
        r += 0.42 * (1 - Math.abs(thread * 2 - 1));
      }
      if (down > 0.97) r *= (1 - down) / 0.03;
      positions.push(Math.cos(angle) * r, y, Math.sin(angle) * r);
    }
  }
  return gridGeometry(positions, rings, sides);
}

/** A surface from rows of points, each point joined to the next in its row and to the one in the next row. */
export function gridGeometry(positions: number[], rows: number, columns: number): BufferGeometry {
  const indices: number[] = [];
  const perRow = columns + 1;
  for (let row = 0; row < rows; row++) {
    for (let column = 0; column < columns; column++) {
      const point = row * perRow + column;
      indices.push(point, point + 1, point + perRow, point + 1, point + perRow + 1, point + perRow);
    }
  }
  const geometry = new BufferGeometry();
  geometry.setAttribute("position", new BufferAttribute(new Float32Array(positions), 3));
  geometry.setIndex(indices);
  geometry.computeVertexNormals();
  return geometry;
}
