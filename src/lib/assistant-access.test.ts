import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  accessView,
  beginsWithText,
  DISCLOSURE_OUTDATED,
  disclosureBlocks,
  INITIAL_ACCESS,
  isRefusal,
  needsReading,
  nextAccess,
  refusedByState,
  shownBalance,
  type AccessContext,
  type AccessEvent,
  type AccessState,
  type AssistantAccess,
} from "./assistant-access.ts";

const DISCLOSURE = { version: 1, text: "Title\n\nSample", language: "en", accepted: false };
const NOT_ENABLED = "assistant.reasons.ai_clinic_not_enabled";
const PAUSED = "assistant.reasons.ai_disabled";
const DAILY_CAP = "assistant.reasons.ai_daily_cap_reached";
const BALANCE_EMPTY = "assistant.reasons.ai_balance_empty";

const TEXT_ONLY = { voice: false, maxPhotos: 0, balanceRials: 0 };
const OFF: AssistantAccess = { available: false, reason: NOT_ENABLED, clinicEnabled: false, ...TEXT_ONLY, disclosure: DISCLOSURE };
const ON: AssistantAccess = { available: true, reason: null, clinicEnabled: true, ...TEXT_ONLY, disclosure: DISCLOSURE };
const NOT_LISTED: AssistantAccess = { ...OFF, disclosure: null };

const OWNER: AccessContext = { isOwner: true, offline: false, tab: "chat" };
const COLLEAGUE: AccessContext = { ...OWNER, isOwner: false };

const read = (access: AssistantAccess): AccessEvent => ({ type: "read", access });
const after = (...events: AccessEvent[]): AccessState => events.reduce(nextAccess, INITIAL_ACCESS);
const owner = (state: AccessState, context: Partial<AccessContext> = {}) => accessView(state, { ...OWNER, ...context });
const colleague = (state: AccessState, context: Partial<AccessContext> = {}) => accessView(state, { ...COLLEAGUE, ...context });
const lineOf = (state: AccessState, context?: Partial<AccessContext>) => owner(state, context).line?.key ?? null;

/** Everything the page can say about "off". */
function saysOff(state: AccessState): boolean {
  return (["chat", "log"] as const).some((tab) => {
    const view = owner(state, { tab });
    return view.bar === "off" || view.foot === "off" || view.foot === "none" || view.line?.key === "assistant.access.turnedOff";
  });
}

const canTurnOff = (state: AccessState, context: Partial<AccessContext> = {}) =>
  (["chat", "log"] as const).every((tab) => ["on", "turnOff"].includes(owner(state, { ...context, tab }).bar ?? ""));

describe("the owner", () => {
  test("while the page opens: neither on nor off, and nothing can be sent", () => {
    const view = owner(INITIAL_ACCESS);
    assert.deepEqual(view, { bar: "reading", line: null, foot: "chat", blocked: true, locked: true });
  });

  test("off: said once on each tab, with the way to turn it on (AC-131)", () => {
    const state = after(read(OFF));
    assert.deepEqual(owner(state), { bar: null, line: null, foot: "off", blocked: true, locked: true });
    assert.equal(owner(state, { tab: "log" }).bar, "off");
  });

  test("off because the text changed: the same, with the reason (AC-140)", () => {
    const state = after(read({ ...OFF, reason: DISCLOSURE_OUTDATED }));
    assert.equal(owner(state).foot, "off");
    assert.equal(lineOf(state), DISCLOSURE_OUTDATED);
    assert.equal(lineOf(state, { tab: "log" }), DISCLOSURE_OUTDATED);
  });

  test("on: ready, and it can be turned off on both tabs", () => {
    const state = after(read(ON));
    assert.deepEqual(owner(state), { bar: "on", line: null, foot: "chat", blocked: false, locked: false });
    assert.ok(canTurnOff(state));
  });

  test("on but not usable: the reason, a locked message box, and turning off stays (AC-136, AC-142)", () => {
    for (const [reason, key] of [
      [BALANCE_EMPTY, BALANCE_EMPTY],
      [PAUSED, "assistant.access.paused"],
    ]) {
      const state = after(read({ ...ON, available: false, reason }));
      assert.equal(lineOf(state), key);
      assert.equal(owner(state).locked, true);
      assert.ok(canTurnOff(state));
      assert.equal(saysOff(state), false);
    }
  });

  test("not available for the clinic yet: one line, no text and no button (AC-139)", () => {
    const state = after(read(NOT_LISTED));
    for (const tab of ["chat", "log"] as const) {
      const view = owner(state, { tab });
      assert.deepEqual([view.bar, view.line?.key, view.foot], [null, "assistant.access.notYet", "none"]);
    }
  });

  test("offline: the last state is not shown and nothing can be started (AC-141)", () => {
    for (const access of [ON, OFF, NOT_LISTED]) {
      for (const state of [after(read(access)), after(read(access), { type: "connectionLost" })]) {
        const view = owner(state, { offline: true });
        assert.deepEqual(view, {
          bar: null,
          line: { icon: "offline", key: "assistant.access.needsServer" },
          foot: "chat",
          blocked: true,
          locked: true,
        });
      }
    }
  });
});

describe("turning on", () => {
  test("a confirmed acceptance is on at once, and says so until the first message", () => {
    const state = after(read(OFF), { type: "turnedOn", disclosure: DISCLOSURE });
    assert.equal(owner(state).bar, "on");
    assert.equal(owner(state).locked, false);
    assert.equal(lineOf(state), "assistant.access.turnedOn");
    assert.equal(lineOf(nextAccess(state, read(ON))), "assistant.access.turnedOn", "the read after it changes nothing");
    assert.equal(lineOf(nextAccess(state, { type: "messageSent" })), null);
  });

  test("an unanswered acceptance is never shown as off, whatever fails afterwards (C-1, AC-138)", () => {
    const failures: AccessEvent[] = [
      { type: "readFailed" },
      { type: "connectionLost" },
      { type: "acceptanceUnanswered" },
      { type: "messageSent" },
    ];
    for (const before of [after(read(OFF)), after(read({ ...OFF, reason: DISCLOSURE_OUTDATED }))]) {
      let state = nextAccess(before, { type: "acceptanceUnanswered" });
      for (const failure of [null, ...failures, ...failures]) {
        if (failure) state = nextAccess(state, failure);
        assert.equal(saysOff(state), false, failure?.type ?? "unanswered");
        const view = owner(state);
        assert.deepEqual([view.line?.key, view.foot, view.blocked, view.locked], ["assistant.access.needsServer", "chat", true, true]);
        assert.ok(needsReading(state));
      }
    }
  });

  test("the next answer settles an unanswered acceptance: on with its message, or off", () => {
    const state = after(read(OFF), { type: "acceptanceUnanswered" }, { type: "connectionLost" });
    const on = nextAccess(state, read(ON));
    assert.equal(lineOf(on), "assistant.access.turnedOn");
    assert.ok(canTurnOff(on));
    assert.equal(owner(nextAccess(state, read(OFF))).foot, "off");
    assert.equal(lineOf(nextAccess(nextAccess(state, read(OFF)), read(ON))), null, "a later on is not his click");
  });

  test("only a clear refusal by the server is one", () => {
    assert.ok(isRefusal(DISCLOSURE_OUTDATED));
    assert.ok(isRefusal(NOT_ENABLED));
    assert.ok(isRefusal("assistant.errors.ownerOnly"));
    assert.equal(isRefusal("auth.errors.serverUnreachable"), false);
    assert.equal(isRefusal("errors.unknown"), false);
  });
});

describe("turning off", () => {
  test("from the click on nothing can be sent, and no result is claimed (N-2)", () => {
    const state = after(read(ON), { type: "turningOff" });
    const view = owner(state);
    assert.deepEqual([view.bar, view.blocked, view.locked, view.foot], ["turningOff", true, true, "chat"]);
    assert.equal(saysOff(state), false);
  });

  test("confirmed: off with its message, also when the read after it fails", () => {
    const state = after(read(ON), { type: "turningOff" }, { type: "turnedOff" });
    for (const next of [state, nextAccess(state, { type: "readFailed" }), nextAccess(state, read(OFF))]) {
      assert.equal(owner(next).foot, "off");
      assert.equal(lineOf(next), "assistant.access.turnedOff");
      assert.equal(owner(next).blocked, true);
    }
    assert.ok(needsReading(state), "the full answer is still to come");
    assert.equal(needsReading(nextAccess(state, read(OFF))), false);
  });

  test("failed: it may still be on, and turning off stays, also offline (N-6, AC-138)", () => {
    const state = after(read(ON), { type: "turningOff" }, { type: "turningOffFailed" });
    for (const next of [state, nextAccess(state, { type: "readFailed" }), nextAccess(state, { type: "connectionLost" })]) {
      for (const offline of [false, true]) {
        assert.equal(lineOf(next, { offline }), "assistant.access.offNotSure");
        assert.ok(canTurnOff(next, { offline }));
        assert.equal(owner(next, { offline }).blocked, true);
        assert.equal(saysOff(next), false);
      }
      assert.ok(needsReading(next));
    }
    assert.equal(owner(nextAccess(state, read(ON))).bar, "on");
  });

  test("a clinic no longer on the server's list: turned off without the band, afterwards not available (AC-139)", () => {
    const state = after(read({ ...ON, available: false, reason: PAUSED }), { type: "turningOff" }, { type: "turnedOff" });
    for (const next of [state, nextAccess(state, read(NOT_LISTED))]) {
      assert.deepEqual([owner(next).foot, lineOf(next)], ["none", "assistant.access.turnedOff"]);
    }
  });

  test("it stays possible while a later read is not answered (N-3)", () => {
    for (const lost of [{ type: "readFailed" }, { type: "connectionLost" }] as const) {
      const state = after(read(ON), lost);
      assert.ok(canTurnOff(state));
      assert.equal(owner(state).bar, "turnOff", "without saying that it is on");
      assert.equal(owner(state).blocked, true);
    }
  });
});

describe("a colleague", () => {
  test("sees the server's off, and only that (AC-132)", () => {
    const view = colleague(after(read(NOT_LISTED)));
    assert.deepEqual(view, { bar: null, line: null, foot: "askOwner", blocked: true, locked: true });
    assert.equal(colleague(after(read(NOT_LISTED), { type: "readFailed" })).foot, "askOwner");
  });

  test("is not locked while the state is read, unknown or on, whatever the reason", () => {
    const free = { bar: null, line: null, foot: "chat", blocked: false, locked: false };
    const states = [
      INITIAL_ACCESS,
      after({ type: "readFailed" }),
      after(read(ON)),
      after(read(ON), { type: "readFailed" }),
      after(read({ ...ON, available: false, reason: PAUSED, disclosure: null })),
    ];
    for (const state of states) assert.deepEqual(colleague(state), free);
  });

  test("offline, only the message box is locked, as before", () => {
    for (const state of [INITIAL_ACCESS, after(read(NOT_LISTED), { type: "connectionLost" })]) {
      assert.deepEqual(colleague(state, { offline: true }), { bar: null, line: null, foot: "chat", blocked: false, locked: true });
    }
  });
});

test("the page opens with the text only for an owner who never accepted it, while it is off", () => {
  const begins = (state: AccessState, context = OWNER) => beginsWithText(state, accessView(state, context));
  assert.ok(begins(after(read(OFF))));
  assert.ok(begins(after(read({ ...OFF, reason: DISCLOSURE_OUTDATED }))), "an earlier text does not count");
  assert.equal(begins(after(read({ ...OFF, disclosure: { ...DISCLOSURE, accepted: true } }))), false, "turned off since");
  for (const state of [INITIAL_ACCESS, after(read(ON)), after(read(NOT_LISTED)), after({ type: "readFailed" })]) {
    assert.equal(begins(state), false);
  }
  assert.equal(begins(after(read(OFF)), COLLEAGUE), false);
  const turnedOff = after(read(OFF), { type: "turnedOn", disclosure: DISCLOSURE }, { type: "turnedOff" });
  assert.equal(begins(turnedOff), false);
});

test("only refusals because of the state have the state read again", () => {
  assert.ok([NOT_ENABLED, DISCLOSURE_OUTDATED, PAUSED, BALANCE_EMPTY].every(refusedByState));
  assert.equal(refusedByState(DAILY_CAP), false);
});

test("only the owner sees the balance, and only as the server just gave it", () => {
  const charged: AssistantAccess = { ...ON, balanceRials: 1_500_000 };
  assert.equal(shownBalance(after(read(charged)), true), 1_500_000);
  assert.equal(shownBalance(after(read({ ...ON, available: false, reason: BALANCE_EMPTY, balanceRials: -200 })), true), -200);
  assert.equal(shownBalance(after(read(OFF)), true), 0, "also before it is turned on");
  assert.equal(shownBalance(after(read(charged)), false), null);
  assert.equal(shownBalance(after(read(NOT_LISTED)), true), null);
  assert.equal(shownBalance(after(read(charged), { type: "connectionLost" }), true), null);
  assert.equal(shownBalance(after(read(charged), { type: "turnedOn", disclosure: DISCLOSURE }), true), null);
});

describe("disclosureBlocks", () => {
  test("changes no word and no line break", () => {
    for (const text of ["Title\n\n1. One\nfirst\nsecond\n\nEnd <b>*x*</b>", "one line", "Title\nsecond\n\n\nEnd\n", ""]) {
      const parts = disclosureBlocks(text).map(({ heading, body }) => heading + body);
      assert.equal(parts.join("\n\n"), text);
    }
  });

  test("the first block is the title, and the first line of a longer block is its heading", () => {
    assert.deepEqual(disclosureBlocks("Title\n\nPlain\n\n1. One\nfirst\nsecond"), [
      { title: true, heading: "", body: "Title" },
      { title: false, heading: "", body: "Plain" },
      { title: false, heading: "1. One", body: "\nfirst\nsecond" },
    ]);
  });
});
