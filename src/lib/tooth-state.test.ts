import assert from "node:assert/strict";
import { test } from "node:test";
import {
  eruptionOf,
  findingsOf,
  healthyTooth,
  isGone,
  isRecorded,
  isWisdomTooth,
  toothNumber,
  toothOfNumber,
  withEruption,
  withoutFindings,
  withStatus,
  type ToothState,
} from "./tooth-state.ts";

const tooth = (change: Partial<ToothState> = {}): ToothState => ({ ...healthyTooth(38), ...change });

test("a tooth's number and place are the same thing", () => {
  assert.deepEqual(toothOfNumber(38), { quadrant: 3, position: 8 });
  assert.equal(toothNumber({ quadrant: 1, position: 4 }), 14);
  assert.deepEqual([18, 28, 38, 48].map(isWisdomTooth), [true, true, true, true]);
  assert.equal(isWisdomTooth(37), false);
});

test("only a change counts as recorded", () => {
  assert.equal(isRecorded(tooth()), false);
  for (const change of [{ status: "implant" }, { caries: true }, { mesialTilt: -1 }, { depth: 5 }, { notes: "x" }] as const) {
    assert.equal(isRecorded(tooth(change)), true, JSON.stringify(change));
  }
});

test("a status clears findings and position but keeps the notes, and is taken back by choosing it again", () => {
  const recorded = tooth({ caries: true, crown: true, mesialTilt: 45, buccalTilt: 5, depth: 95, notes: "near the nerve" });
  const missing = withStatus(recorded, "missing");
  assert.deepEqual(missing, tooth({ status: "missing", notes: "near the nerve" }));
  assert.deepEqual(withStatus(missing, "missing"), tooth({ notes: "near the nerve" }));
  assert.equal(withStatus(missing, "implant").status, "implant");
});

test("a tooth is gone when missing or never erupted, not when replaced", () => {
  assert.deepEqual(
    (["present", "implant", "missing", "absent"] as const).map((status) => isGone(tooth({ status }))),
    [false, false, true, true],
  );
  assert.equal(isGone(undefined), false);
});

test("the depth says how far a tooth has erupted", () => {
  assert.deepEqual(
    [0, 19, 20, 59, 60, 140].map((depth) => eruptionOf(tooth({ depth }))),
    ["full", "full", "partial", "partial", "impacted", "impacted"],
  );
});

test("an eruption brings the tooth back; a full one also straightens it", () => {
  const impacted = withEruption(tooth({ status: "missing" }), "impacted");
  assert.deepEqual([impacted.status, eruptionOf(impacted)], ["present", "impacted"]);
  const partial = withEruption({ ...impacted, mesialTilt: 45 }, "partial");
  assert.deepEqual([partial.mesialTilt, eruptionOf(partial)], [45, "partial"]);
  assert.deepEqual(withEruption({ ...partial, caries: true }, "full"), tooth({ caries: true }));
});

test("healthy clears the findings and the status", () => {
  assert.deepEqual(findingsOf(tooth({ crown: true, caries: true })), ["caries", "crown"]);
  assert.deepEqual(withoutFindings(tooth({ caries: true, filled: true, mesialTilt: 5 })), tooth({ mesialTilt: 5 }));
  assert.equal(withoutFindings(tooth({ status: "implant" })).status, "present");
});
