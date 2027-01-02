import assert from "node:assert/strict";
import { describe, test } from "node:test";
import type { Payment } from "@/lib/payments";
import type { TreatmentFee } from "@/lib/treatment-fees";
import {
  ageInYears,
  clampPage,
  countLines,
  financeEntries,
  fitChips,
  chipsFitBesideTitle,
  isWideLayout,
  mayShortenTitle,
  pageRows,
  workColumns,
  type ChipWidths,
  type WorkAccess,
} from "./patient-page.ts";

/** The permission sets of the spec (AC-73). */
const SETS: Record<string, WorkAccess> = {
  P1: { appointments: true, treatments: true, finance: true, financeRecord: true, treatmentsCreate: true },
  P2: { appointments: true, treatments: true, finance: true, financeRecord: false, treatmentsCreate: true },
  P3: { appointments: true, treatments: true, finance: true, financeRecord: true, treatmentsCreate: false },
  P4: { appointments: false, treatments: true, finance: true, financeRecord: true, treatmentsCreate: false },
  P5: { appointments: true, treatments: true, finance: false, financeRecord: false, treatmentsCreate: true },
  P6: { appointments: false, treatments: false, finance: false, financeRecord: false, treatmentsCreate: false },
};

describe("workColumns", () => {
  test("two columns follow AC-73 for every set", () => {
    assert.deepEqual(workColumns(SETS.P1, true), [["appointments", "treatments"], ["finance"]]);
    assert.deepEqual(workColumns(SETS.P2, true), [["treatments", "appointments"], ["finance"]]);
    assert.deepEqual(workColumns(SETS.P3, true), [["appointments", "treatments"], ["finance"]]);
    assert.deepEqual(workColumns(SETS.P4, true), [["treatments"], ["finance"]]);
    assert.deepEqual(workColumns(SETS.P5, true), [["treatments"], ["appointments"]]);
    assert.deepEqual(workColumns(SETS.P6, true), []);
  });

  test("one column keeps each set's priority order (AC-73)", () => {
    assert.deepEqual(workColumns(SETS.P1, false), [["appointments", "treatments", "finance"]]);
    assert.deepEqual(workColumns(SETS.P2, false), [["treatments", "appointments", "finance"]]);
    assert.deepEqual(workColumns(SETS.P3, false), [["appointments", "finance", "treatments"]]);
    assert.deepEqual(workColumns(SETS.P4, false), [["finance", "treatments"]]);
    assert.deepEqual(workColumns(SETS.P5, false), [["treatments", "appointments"]]);
    assert.deepEqual(workColumns(SETS.P6, false), []);
  });

  test("a single section takes one column of its own", () => {
    const onlyAppointments = { ...SETS.P6, appointments: true };
    assert.deepEqual(workColumns(onlyAppointments, true), [["appointments"]]);
  });
});

test("isWideLayout switches at 55rem", () => {
  assert.equal(isWideLayout(879, 16), false);
  assert.equal(isWideLayout(880, 16), true);
});

describe("chipsFitBesideTitle", () => {
  test("keeps the chips beside the title from 28rem of room (fa, 1280: 536 px left)", () => {
    assert.equal(chipsFitBesideTitle({ header: 966, title: 140, actions: 266, gap: 12 }, 16), true);
    assert.equal(chipsFitBesideTitle({ header: 878, title: 140, actions: 266, gap: 12 }, 16), true); // 448 px
  });

  test("moves them to a row of their own when the room is narrower (BUG-002)", () => {
    assert.equal(chipsFitBesideTitle({ header: 877, title: 140, actions: 266, gap: 12 }, 16), false); // 447 px
    // de, 1280: a longer title and buttons leave 372 px.
    assert.equal(chipsFitBesideTitle({ header: 966, title: 230, actions: 340, gap: 12 }, 16), false);
  });

  test("scales with the root font size", () => {
    assert.equal(chipsFitBesideTitle({ header: 966, title: 140, actions: 266, gap: 12 }, 20), false); // 536 < 560
  });
});

describe("mayShortenTitle", () => {
  test("never shortens a critical title", () => {
    assert.equal(mayShortenTitle("critical", "x".repeat(120)), false);
  });

  test("keeps warnings up to 40 characters, counted as characters, not UTF-16 units", () => {
    assert.equal(mayShortenTitle("warning", "ب".repeat(40)), false);
    assert.equal(mayShortenTitle("warning", "ب".repeat(41)), true);
    assert.equal(mayShortenTitle("warning", "😀".repeat(40)), false);
  });

  test("may shorten any info title", () => {
    assert.equal(mayShortenTitle("info", "short"), true);
  });
});

describe("countLines", () => {
  test("wraps when the next item does not fit with its gap", () => {
    assert.equal(countLines([], 100, 6), 0);
    assert.equal(countLines([47, 47], 100, 6), 1);
    assert.equal(countLines([47, 48], 100, 6), 2);
  });

  test("an item wider than the row takes a line of its own", () => {
    assert.equal(countLines([20, 300, 20], 100, 6), 3);
  });
});

describe("fitChips", () => {
  const base: ChipWidths = { fixed: [], info: [], more: 30, notesFull: 0, notesCompact: 0, available: 500, gap: 6 };

  test("shows everything when it fits", () => {
    const fit = fitChips({ ...base, fixed: [150, 120], info: [100], notesFull: 90, notesCompact: 24 });
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: false });
  });

  test("shrinks the notes badge before folding any info chip (D-044)", () => {
    const fit = fitChips({ ...base, fixed: [150, 120], info: [100], notesFull: 120, notesCompact: 24 });
    // Full notes: 490 + 3 gaps = 508 (2 lines); notes icon: 394 + 3 gaps = 412 (1 line).
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: true });
  });

  test("then folds info chips, last first, with the notes badge as its icon", () => {
    const fit = fitChips({ ...base, fixed: [150, 120], info: [100, 100], notesFull: 90, notesCompact: 24 });
    // Full notes: 560 + 4 gaps (2 lines); notes icon: 494 + 4 gaps = 518 (2 lines);
    // one info, "+N" and the icon: 424 + 4 gaps = 448 (1 line).
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: true });
  });

  test("the sample row at 1280 (fa) keeps its info chip and shows the notes icon", () => {
    // Widths measured in the harness: critical 182, warning 143, info 119, "+N" 29, notes 103 / 30, row 526.
    const fit = fitChips({ ...base, fixed: [182, 143], info: [119], more: 29, notesFull: 103, notesCompact: 30, available: 526 });
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: true });
  });

  test("without notes, folding info chips leaves no badge to shrink", () => {
    const fit = fitChips({ ...base, fixed: [200, 150], info: [100, 100] });
    // Both infos: 550 + 3 gaps (2 lines); one info and "+N": 480 + 3 gaps = 498 (1 line).
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: false });
  });

  test("never folds critical or warning chips: the row wraps, and the extra line takes info chips (S1)", () => {
    const fit = fitChips({ ...base, fixed: [200, 200, 200], info: [100], notesFull: 90, notesCompact: 24 });
    // The three fixed chips need 2 lines on their own; the info chip and the full notes badge fit on the second.
    assert.deepEqual(fit, { shownInfo: 1, notesCompact: false });
  });

  test("keeps at least one info chip when there are only info alerts (AC-3)", () => {
    const fit = fitChips({ ...base, info: [480, 480, 480], available: 500 });
    assert.equal(fit.shownInfo, 1);
  });

  test("notes only: full badge when it fits", () => {
    assert.deepEqual(fitChips({ ...base, notesFull: 90, notesCompact: 24 }), { shownInfo: 0, notesCompact: false });
  });
});

describe("financeEntries", () => {
  const payment = (id: string, kind: "payment" | "refund", paidAt: number) => ({ id, kind, paidAt }) as Payment;
  const fee = (treatmentId: string, performedAt: number) => ({ treatmentId, performedAt }) as TreatmentFee;

  // Local times, so the tests hold in any time zone.
  const at = (day: number, hour: number) => new Date(2026, 11, day, hour).getTime();
  const ids = (entries: ReturnType<typeof financeEntries>) =>
    entries.map((entry) => (entry.kind === "charge" ? entry.fee.treatmentId : entry.payment.id));

  test("lists newest date first, payments and refunds before charges on a date, each list's order kept", () => {
    const entries = financeEntries(
      [fee("t1", at(18, 10)), fee("t2", at(16, 9))],
      [payment("p1", "payment", at(18, 10)), payment("p2", "refund", at(18, 9)), payment("p3", "payment", at(17, 12))],
    );
    assert.deepEqual(ids(entries), ["p1", "p2", "t1", "p3", "t2"]);
    assert.deepEqual(
      entries.map((entry) => entry.kind),
      ["payment", "refund", "charge", "payment", "charge"],
    );
  });

  test("a payment is above a charge of the same date whatever the treatment's hidden time (PRODUCT-011)", () => {
    for (const chargeHour of [0, 10, 14, 23]) {
      const entries = financeEntries([fee("t1", at(18, chargeHour))], [payment("p1", "payment", at(18, 9))]);
      assert.deepEqual(ids(entries), ["p1", "t1"], `charge at ${chargeHour}:00`);
    }
  });

  test("a charge of a later date is above an earlier payment, however late that payment was", () => {
    const entries = financeEntries([fee("t1", at(18, 0))], [payment("p1", "payment", at(17, 23))]);
    assert.deepEqual(ids(entries), ["t1", "p1"]);
  });
});

describe("paging", () => {
  test("clamps to the pages there are", () => {
    assert.equal(clampPage(3, 7), 2);
    assert.equal(clampPage(2, 0), 1);
    assert.equal(clampPage(0, 7), 1);
  });

  test("takes the rows of one page", () => {
    assert.deepEqual(pageRows([1, 2, 3, 4, 5, 6, 7], 2), [6, 7]);
  });
});

test("counts full years only, from the birthday on", () => {
  assert.equal(ageInYears("1989-06-15", "2027-06-14"), 37);
  assert.equal(ageInYears("1989-06-15", "2027-06-15"), 38);
  assert.equal(ageInYears("2026-12-31", "2027-01-02"), 0);
});
