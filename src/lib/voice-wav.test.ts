import assert from "node:assert/strict";
import { test } from "node:test";
import { wavFile } from "./voice-wav.ts";

test("a recording becomes 16 kHz mono WAV", () => {
  const file = wavFile([new Float32Array([0, 1, -1, 0.5]), new Float32Array([0, 1, -3, -0.5])]);
  // The header src-tauri/src/assistant_voice.rs looks for.
  const header = "52494646" + "2c000000" + "57415645666d7420" + "10000000010001" + "00803e0000007d0000" + "02001000" + "64617461" + "08000000";
  assert.equal(Buffer.from(file.subarray(0, 44)).toString("hex"), header);
  assert.deepEqual([...new Int16Array(file.buffer, 44)], [0, 32767, -32767, 0]);
});
