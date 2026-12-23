import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  addDays,
  applyDraft,
  billOf,
  buildCloseoutInput,
  emptyRow,
  enteredParts,
  errorCount,
  hasContent,
  nextAppointmentAt,
  NO_DOCTOR,
  normalizeTooth,
  overpayment,
  paymentAmount,
  parseTimeOfDay,
  paymentChoices,
  validate,
  type CloseoutAccess,
  type CloseoutState,
  type TreatmentRow,
} from "./visit-closeout.ts";

const ALL: CloseoutAccess = { treatments: true, finance: true, appointments: true, markDone: true };
const NOW = Date.UTC(2026, 11, 19, 9, 30);
const toMillis = (iso: string, hhmm: string) => Date.parse(`${iso}T${hhmm}:00Z`);
const performedAt = (iso: string) => Date.parse(`${iso}T12:00:00Z`);

function state(rows: Partial<TreatmentRow>[] = []): CloseoutState {
  return {
    rows: (rows.length ? rows : [{}]).map((row, key) => ({ ...emptyRow(key, "2026-12-19", "doc"), ...row })),
    payment: { choice: null, otherAmount: null, method: "cash", reference: "", paidOn: "2026-12-19", paidTime: "09:30", notes: "", advance: false },
    next: { scheduledOn: "", scheduledTime: "", doctorId: NO_DOCTOR },
    markDone: false,
  };
}

describe("rows and the bill", () => {
  test("a row with only its filled-in day and doctor is not entered and not sent (AC-17)", () => {
    const empty = state();
    const bill = billOf(0, empty.rows);
    assert.equal(hasContent(empty, ALL, bill), false);
    assert.deepEqual(enteredParts(empty, ALL), []);
    assert.deepEqual(buildCloseoutInput("t", empty, ALL, bill, performedAt, toMillis).treatments, []);
  });

  test("the bill adds the fees less their discounts, without free rows", () => {
    const visit = state([{ treatmentTypeId: "a", fee: 1000, discount: 100 }, { treatmentTypeId: "b", noCharge: true }]);
    assert.deepEqual(billOf(500, visit.rows), { debtBefore: 500, visitFees: 900, due: 1400, hasFees: true });
    assert.equal(billOf(0, state([{ treatmentTypeId: "b", noCharge: true }]).rows).hasFees, false);
  });

  test("choices follow the debt (AC-31..AC-33)", () => {
    assert.deepEqual(paymentChoices(billOf(500, state([{ treatmentTypeId: "a", fee: 1000 }]).rows)), ["full", "todayOnly", "none", "other"]);
    assert.deepEqual(paymentChoices(billOf(0, state([{ treatmentTypeId: "a", fee: 1000 }]).rows)), ["full", "none", "other"]);
    assert.deepEqual(paymentChoices(billOf(-500, state().rows)), ["none", "other"]);
    const bill = billOf(500, state([{ treatmentTypeId: "a", fee: 1000 }]).rows);
    const payment = state().payment;
    assert.equal(paymentAmount({ ...payment, choice: "full" }, bill), 1500);
    assert.equal(paymentAmount({ ...payment, choice: "todayOnly" }, bill), 1000);
    assert.equal(paymentAmount({ ...payment, choice: "none" }, bill), null);
    assert.equal(overpayment(2000, bill), 500);
    assert.equal(overpayment(100, billOf(-500, [])), 100);
  });
});

describe("checks before saving", () => {
  test("an entered row needs a type, a doctor and a fee or no charge (AC-18, AC-25)", () => {
    const visit = state([{ tooth: "36", performedBy: "" }]);
    const errors = validate(visit, ALL, billOf(0, visit.rows), NOW, toMillis);
    assert.deepEqual(errors.rows[0], {
      treatmentTypeId: "treatments.errors.typeRequired",
      performedBy: "treatments.errors.performerRequired",
      fee: "visitCloseout.feeOrNoCharge",
    });
    // Without finance.record the fee is not asked for (AC-26).
    const noFinance = { ...ALL, finance: false };
    assert.deepEqual(validate(state([{ treatmentTypeId: "a" }]), noFinance, billOf(0, []), NOW, toMillis).rows, {});
  });

  test("a visit with fees needs a payment choice; an advance needs its tick (AC-29, AC-38)", () => {
    const visit = state([{ treatmentTypeId: "a", fee: 1000 }]);
    const bill = billOf(0, visit.rows);
    assert.equal(validate(visit, ALL, bill, NOW, toMillis).payment.choice, "visitCloseout.pay.required");
    visit.payment = { ...visit.payment, choice: "other", otherAmount: 1500 };
    assert.equal(validate(visit, ALL, bill, NOW, toMillis).payment.advance, "visitCloseout.pay.advanceRequired");
    visit.payment.advance = true;
    assert.equal(errorCount(validate(visit, ALL, bill, NOW, toMillis)), 0);
    visit.payment = { ...visit.payment, otherAmount: null };
    assert.equal(validate(visit, ALL, bill, NOW, toMillis).payment.amount, "payments.errors.invalidAmount");
  });

  test("the next appointment needs both a day and a time, not in the past (AC-45, AC-46)", () => {
    const visit = state();
    visit.next = { ...visit.next, scheduledOn: "2027-01-02" };
    assert.equal(validate(visit, ALL, billOf(0, []), NOW, toMillis).next.scheduledTime, "visitCloseout.next.timeRequired");
    visit.next = { ...visit.next, scheduledOn: "", scheduledTime: "10:00" };
    assert.equal(validate(visit, ALL, billOf(0, []), NOW, toMillis).next.scheduledOn, "visitCloseout.next.dateRequired");
    visit.next = { ...visit.next, scheduledOn: "2026-12-19", scheduledTime: "09:00" };
    assert.equal(validate(visit, ALL, billOf(0, []), NOW, toMillis).next.scheduledTime, "appointments.errors.inPast");
  });

  test("only the done mark is something to save (AC-76)", () => {
    const visit = state();
    visit.markDone = true;
    assert.equal(hasContent(visit, ALL, billOf(0, [])), true);
    assert.equal(hasContent(visit, { ...ALL, markDone: false }, billOf(0, [])), false);
  });
});

describe("the request", () => {
  test("sends the three fee states and the payment as typed", () => {
    const visit = state([{ treatmentTypeId: "a", fee: 1000, tooth: "۳۶" }, { treatmentTypeId: "b", noCharge: true, fee: 5 }]);
    visit.payment = { ...visit.payment, choice: "full", method: "pos", reference: " AB-۱۲ " };
    visit.next = { scheduledOn: "2027-01-02", scheduledTime: "10:00", doctorId: NO_DOCTOR };
    visit.markDone = true;
    const input = buildCloseoutInput("t", visit, ALL, billOf(0, visit.rows), performedAt, toMillis);
    assert.deepEqual(input.treatments.map((t) => [t.tooth, t.fee, t.noCharge]), [["36", { amount: 1000, discount: 0 }, false], ["", null, true]]);
    assert.deepEqual(input.payment, { amount: 1000, method: "pos", paidAt: toMillis("2026-12-19", "09:30"), reference: "AB-12", notes: "", advance: false });
    assert.deepEqual(input.nextAppointment, { doctorId: null, scheduledAt: toMillis("2027-01-02", "10:00") });
    assert.equal(input.markAppointmentDone, true);
    // Without finance.record: no fee and no "no charge" (FR-11a).
    const noFinance = buildCloseoutInput("t", visit, { ...ALL, finance: false }, billOf(0, visit.rows), performedAt, toMillis);
    assert.deepEqual(noFinance.treatments.map((t) => [t.fee, t.noCharge]), [[null, false], [null, false]]);
    assert.equal(noFinance.payment, null);
  });

  test("a draft fills fields only, never the token, no charge, the choice, the advance or the done mark (AC-90)", () => {
    const start = state();
    let key = 10;
    const draft = {
      treatments: [{ treatmentTypeId: "a", fee: 100, noCharge: true }],
      payment: { method: "pos", choice: "full", advance: true },
      next: { scheduledOn: "2027-01-02", scheduledTime: "10:00" },
      markDone: true,
      token: "x",
    };
    const filled = applyDraft(start, draft as never, () => key++);
    assert.equal(filled.rows[0].treatmentTypeId, "a");
    assert.equal(filled.rows[0].noCharge, false);
    assert.equal(filled.payment.method, "pos");
    assert.equal(filled.payment.choice, null);
    assert.equal(filled.payment.advance, false);
    assert.equal(filled.markDone, false);
    assert.equal(filled.next.scheduledTime, "10:00");
    assert.equal("token" in filled, false);
  });
});

describe("helpers", () => {
  test("teeth are typed as FDI codes, with Persian digits and commas", () => {
    assert.equal(normalizeTooth("۱۲، 11"), "11,12");
    assert.equal(normalizeTooth(""), "");
    assert.equal(normalizeTooth("59"), null);
  });

  test("times are typed on the 24-hour clock, in any digits (F1)", () => {
    assert.equal(parseTimeOfDay("17:30"), "17:30");
    assert.equal(parseTimeOfDay("۱۷:۳۰"), "17:30");
    assert.equal(parseTimeOfDay("1730"), "17:30");
    assert.equal(parseTimeOfDay("7.05"), "07:05");
    assert.equal(parseTimeOfDay("930"), "09:30");
    assert.equal(parseTimeOfDay(" "), "");
    assert.equal(parseTimeOfDay("24:00"), null);
    assert.equal(parseTimeOfDay("17:60"), null);
    assert.equal(parseTimeOfDay("5:30 PM"), null);
    const visit = state();
    visit.next = { ...visit.next, scheduledOn: "2027-01-02", scheduledTime: "25:00" };
    assert.equal(validate(visit, ALL, billOf(0, []), NOW, toMillis).next.scheduledTime, "visitCloseout.timeInvalid");
  });

  test("a time still being typed after the date never becomes a time (QA BUG-01)", () => {
    // Like atLocalTime: a partial "HH:MM" would give an invalid date, which crashed the page when formatted.
    const strict = (iso: string, hhmm: string) => {
      if (!/^\d{2}:\d{2}$/.test(hhmm)) throw new RangeError("Invalid time value");
      return toMillis(iso, hhmm);
    };
    const next = { scheduledOn: "2027-01-02", scheduledTime: "", doctorId: NO_DOCTOR };
    for (const typed of ["", "1", "17", "17:", "17:3", "1730", "25:00"]) {
      assert.equal(nextAppointmentAt({ ...next, scheduledTime: typed }, strict), null, typed);
    }
    assert.equal(nextAppointmentAt({ ...next, scheduledOn: "", scheduledTime: "17:30" }, strict), null);
    assert.equal(nextAppointmentAt({ ...next, scheduledTime: "17:30" }, strict), toMillis("2027-01-02", "17:30"));
    const visit = state();
    visit.next = { ...next, scheduledTime: "1" };
    assert.equal(validate(visit, ALL, billOf(0, []), NOW, strict).next.scheduledTime, "visitCloseout.timeInvalid");
    assert.equal(buildCloseoutInput("t", visit, ALL, billOf(0, []), performedAt, strict).nextAppointment, null);
  });

  test("quick dates count whole days", () => {
    assert.equal(addDays("2026-12-19", 14), "2027-01-02");
    assert.equal(addDays("2026-03-20", 7), "2026-03-27");
  });
});
