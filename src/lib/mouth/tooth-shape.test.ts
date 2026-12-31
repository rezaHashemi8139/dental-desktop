import assert from "node:assert/strict";
import { test } from "node:test";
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
