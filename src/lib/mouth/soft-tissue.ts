import { BufferGeometry, Float32BufferAttribute, SphereGeometry } from "three";
import { archEnd, archPoint, gumPoints, gumTriangles } from "@/lib/mouth/arch";
import { gridGeometry } from "@/lib/mouth/tooth-geometry";
import type { Jaw, Mouth } from "@/lib/mouth/tooth-sizes";

/** Gives a jaw's gum the shape its teeth leave. */
export function shapeGum(geometry: BufferGeometry, jaw: Jaw, mouth: Mouth) {
  geometry.setAttribute("position", new Float32BufferAttribute(gumPoints(jaw, mouth), 3));
  if (!geometry.index) geometry.setIndex(gumTriangles(jaw));
  geometry.computeVertexNormals();
  geometry.computeBoundingSphere();
}

/** The roof of the mouth, inside the upper teeth, with its ridges. */
export function palateGeometry(): BufferGeometry {
  const rows = 46;
  const columns = 24;
  const start = 1.2;
  const points: number[] = [];
  for (let row = 0; row <= rows; row++) {
    const { x, z, outX, outZ } = archPoint("upper", start + ((archEnd("upper") - start) * row) / rows);
    const halfWidth = Math.max(0.2, x - outX * 4);
    for (let column = 0; column <= columns; column++) {
      const across = (column / columns) * 2 - 1;
      const vault = (1 - across * across) ** 0.62;
      const middleRidge = 0.25 * Math.exp(-across * across * 300);
      const ridges = row < rows * 0.5 ? 0.22 * Math.sin(row * 1.5) * vault * Math.min(1, Math.abs(across) * 5) : 0;
      points.push(halfWidth * across, 11 + vault * Math.min(13, halfWidth * 0.62) - middleRidge + ridges, z - outZ * 4);
    }
  }
  return gridGeometry(points, rows, columns);
}

/** The tongue: a flattened ball with a groove along its middle. */
export function tongueGeometry(): BufferGeometry {
  const geometry = new SphereGeometry(1, 64, 48);
  const points = geometry.attributes.position;
  for (let index = 0; index < points.count; index++) {
    const [x, y, z] = [points.getX(index), points.getY(index), points.getZ(index)];
    const halfWidth = 16.5 * (1 - 0.22 * Math.max(0, z) ** 2);
    const groove = y > 0 ? 1.5 * Math.exp(-x * x * 45) * (1 - z * z * 0.6) : 0;
    const droop = 2.2 * z * z * (z > 0 ? 1 : -0.6);
    points.setXYZ(index, x * halfWidth, y * 6.5 - groove - droop - 9.5, z * 25 + 12);
  }
  geometry.computeVertexNormals();
  return geometry;
}
