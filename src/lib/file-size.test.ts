import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { fileSize } from "./file-size.ts";

describe("the size of a file", () => {
  test("is shown in the largest unit it fills", () => {
    assert.deepEqual(fileSize(0), { n: 0, unit: "bytes", decimals: 0 });
    assert.deepEqual(fileSize(1023), { n: 1023, unit: "bytes", decimals: 0 });
    assert.deepEqual(fileSize(1536), { n: 1.5, unit: "kb", decimals: 1 });
    assert.deepEqual(fileSize(20 * 1024 ** 2), { n: 20, unit: "mb", decimals: 0 });
    assert.deepEqual(fileSize(5000 * 1024 ** 3), { n: 5000, unit: "gb", decimals: 0 });
  });
});
