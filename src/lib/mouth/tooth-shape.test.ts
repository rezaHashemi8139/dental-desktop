import assert from "node:assert/strict";
import { test } from "node:test";
import { DECAY_GROUP, FILLING_GROUP, ROOT_GROUP, toothGeometry, toothSurface } from "./tooth-geometry.ts";
import { nerveGeometry } from "./tooth-nerves.ts";
import { rootsOf, toothShape } from "./tooth-shape.ts";
import { JAWS, TOOTH_SIZES } from "./tooth-sizes.ts";

test("every tooth is solid from its crown to near the tip of a root, and ends where its size says", () => {
  for (const jaw of JAWS) {
    for (const [index, size] of TOOTH_SIZES[jaw].entries()) {
      const name = `${jaw} ${index + 1}`;
      const shape = toothShape(size, jaw);
      const isSolidAt = (y: number) => {
        for (let x = -size.width; x <= size.width; x += 0.25) {
          for (let z = -size.thickness; z <= size.thickness; z += 0.25) if (shape(x, y, z) < 0) return true;
        }
        return false;
      };
      for (const y of [size.height * 0.8, size.height * 0.4, 0, -size.rootLength * 0.5, -size.rootLength * 0.85]) {
        assert.ok(isSolidAt(y), `${name} at ${y}`);
      }
      for (const y of [size.height + 0.5, -size.rootLength * 1.04 - 0.5]) assert.ok(!isSolidAt(y), `${name} at ${y}`);
    }
  }
});

test("the nerves stay inside every tooth and reach down each of its roots", () => {
  for (const jaw of JAWS) {
    for (const [index, size] of TOOTH_SIZES[jaw].entries()) {
      const name = `${jaw} ${index + 1}`;
      const shape = toothShape(size, jaw);
      const { array } = nerveGeometry(size, jaw).getAttribute("position");
      const points = Array.from({ length: array.length / 3 }, (_, i) => [array[i * 3], array[i * 3 + 1], array[i * 3 + 2]]);
      for (const [x, y, z] of points) assert.ok(shape(x, y, z) < 0, `${name} at ${x}, ${y}, ${z}`);
      for (const { tip, bend, length } of rootsOf(size, jaw)) {
        const reached = points.some(([x, y, z]) => y < -length * 0.9 && Math.hypot(x - tip[0] - bend, z - tip[1]) < 1);
        assert.ok(reached, `${name}: root at ${tip}`);
      }
    }
  }
});

test("decay and fillings change the crown of every tooth, and leave its outline and its roots as they are", () => {
  for (const jaw of JAWS) {
    for (const [index, size] of TOOTH_SIZES[jaw].entries()) {
      const surface = toothSurface(size, jaw);
      const shape = toothShape(size, jaw);
      const geometryWith = (caries: boolean, filled: boolean) => {
        const { normal } = toothGeometry(surface, size, { caries, filled });
        normal.computeBoundingBox();
        const { array } = normal.getAttribute("position");
        let deepest = 0;
        for (let i = 0; i < array.length; i += 3) deepest = Math.min(deepest, shape(array[i], array[i + 1], array[i + 2]));
        return { box: normal.boundingBox!, sizes: normal.groups.map(({ count }) => count), deepest };
      };
      const healthy = geometryWith(false, false);
      assert.deepEqual([healthy.sizes[DECAY_GROUP], healthy.sizes[FILLING_GROUP]], [0, 0]);

      for (const [caries, filled] of [[true, false], [false, true], [true, true]]) {
        const name = `${jaw} ${index + 1}, caries ${caries}, filled ${filled}`;
        const { box, sizes, deepest } = geometryWith(caries, filled);
        assert.deepEqual([sizes[DECAY_GROUP] > 0, sizes[FILLING_GROUP] > 0], [caries, filled], name);
        assert.equal(sizes[ROOT_GROUP], healthy.sizes[ROOT_GROUP], name);
        assert.equal(deepest < healthy.deepest - 0.3, caries, `${name}: ${deepest}`);
        for (const side of ["min", "max"] as const) assert.ok(box[side].distanceTo(healthy.box[side]) < 0.2, `${name}: ${side}`);
      }
    }
  }
});
