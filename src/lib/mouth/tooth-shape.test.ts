import assert from "node:assert/strict";
import { test } from "node:test";
import type { BufferGeometry } from "three";
import { DECAY_GROUP, ROOT_GROUP, toothGeometry } from "./tooth-geometry.ts";
import { toothShape } from "./tooth-shape.ts";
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

test("a cavity sinks into every tooth and leaves its outline, its roots and the healthy tooth as they are", () => {
  for (const jaw of JAWS) {
    for (const [index, size] of TOOTH_SIZES[jaw].entries()) {
      const name = `${jaw} ${index + 1}`;
      const { healthy, decayed } = toothGeometry(size, jaw);
      const groupSize = (geometry: BufferGeometry, group: number) => geometry.groups[group].count;
      assert.equal(groupSize(healthy.normal, DECAY_GROUP), 0, name);
      assert.ok(groupSize(decayed.normal, DECAY_GROUP) > 0, name);
      assert.equal(groupSize(decayed.normal, ROOT_GROUP), groupSize(healthy.normal, ROOT_GROUP), name);

      const shape = toothShape(size, jaw);
      const { array } = decayed.normal.getAttribute("position");
      let deepest = 0;
      for (let i = 0; i < array.length; i += 3) deepest = Math.min(deepest, shape(array[i], array[i + 1], array[i + 2]));
      assert.ok(deepest < -0.3, `${name}: ${deepest}`);
      for (const geometry of [healthy, decayed]) geometry.normal.computeBoundingBox();
      for (const side of ["min", "max"] as const) {
        assert.ok(decayed.normal.boundingBox![side].distanceTo(healthy.normal.boundingBox![side]) < 0.2, `${name}: ${side}`);
      }
    }
  }
});
