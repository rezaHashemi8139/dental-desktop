import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { applyEvent, EMPTY_CHAT, fromOpened, fromStored, retryOffered, spendUndo, workingKey, type AssistantCard, type AssistantEvent, type ChatState } from "./assistant-chat.ts";

const PATIENT = {
  id: "aa",
  firstName: "سارا",
  lastName: "نمونه",
  fatherName: "",
  fileNumber: 1001,
  birthDate: "",
  maskedPhone: "…1234",
  nextAppointment: null,
};
const SLOT = { at: 0, doctorId: null, doctorName: "" };

function run(events: AssistantEvent[]): ChatState {
  return events.reduce(applyEvent, EMPTY_CHAT);
}

describe("applyEvent", () => {
  test("texts and cards are listed in order", () => {
    const state = run([
      { kind: "sent", text: "سلام" },
      { kind: "card", callId: "c1", card: { type: "tooMany" } },
      { kind: "text", text: "پیدا نشد" },
    ]);
    assert.deepEqual(
      state.items.map((i) => i.kind),
      ["user", "card", "assistant"],
    );
  });

  test("a confirmation becomes its done card in place (FR-48)", () => {
    const confirm: AssistantCard = {
      type: "confirm",
      token: "t",
      action: "create",
      patient: PATIENT,
      current: null,
      proposed: SLOT,
      reasons: ["noAutoPermission"],
      clash: null,
      lastSyncedAt: null,
      changed: false,
    };
    const done: AssistantCard = { type: "done", action: "create", patient: PATIENT, slot: SLOT, undoToken: "u", undoUntil: 1, automatic: false, already: false };
    const state = run([
      { kind: "card", callId: "c2", card: confirm },
      { kind: "text", text: "بعدی" },
      { kind: "card", callId: "c2", card: done },
    ]);
    assert.equal(state.items.length, 2);
    assert.deepEqual(state.items[0], { id: 3, kind: "card", callId: "c2", card: done });
  });

  test("a chooser is answered once the turn goes on, but not by an undo", () => {
    const chooser: AssistantCard = { type: "chooser", asks: "meantPatient", rows: [{ token: "t", patient: PATIENT, booking: null, warnings: [] }], noneToken: "n" };
    const asked: AssistantEvent[] = [
      { kind: "working", tool: "search_patients" },
      { kind: "card", callId: "c1", card: chooser },
      { kind: "card", callId: "undo", card: { type: "cancelled", action: "undo" } },
    ];
    const noneToken = (events: AssistantEvent[]) => run(events).items.flatMap((i) => (i.kind === "card" && i.card.type === "chooser" ? [i.card.noneToken] : []));
    assert.deepEqual(noneToken(asked), ["n"]);
    assert.deepEqual(noneToken([...asked, { kind: "working", tool: "create_appointment" }]), [null]);
    assert.deepEqual(noneToken([...asked, { kind: "text", text: "باشد" }]), [null]);
  });

  test("a message shows the photos the page sent with it", () => {
    const photos = [{ id: 1, url: "data:image/jpeg;base64,/9j/AA==" }];
    assert.deepEqual(run([{ kind: "sent", text: "", images: 1, photos }]).items, [{ id: 1, kind: "user", text: "", images: 1, photos }]);
  });

  test("undo cards never replace each other", () => {
    const state = run([
      { kind: "card", callId: "undo", card: { type: "cancelled", action: "undo" } },
      { kind: "card", callId: "undo", card: { type: "cancelled", action: "undo" } },
    ]);
    assert.equal(state.items.length, 2);
  });

  test("a done undo takes the Undo button off its card only", () => {
    const done = (undoToken: string): AssistantCard => ({ type: "done", action: "create", patient: PATIENT, slot: SLOT, undoToken, undoUntil: 1, automatic: true, already: false });
    const state = spendUndo(
      run([
        { kind: "card", callId: "c1", card: done("u1") },
        { kind: "card", callId: "c2", card: done("u2") },
      ]),
      "u1",
    );
    const tokens = state.items.map((i) => (i.kind === "card" && i.card.type === "done" ? i.card.undoToken : undefined));
    assert.deepEqual(tokens, [null, "u2"]);
  });

  test("a payment that was taken back loses its Undo button, and so does no other", () => {
    const recorded = (undoToken: string): AssistantCard => ({
      type: "payment", step: "recorded", patient: PATIENT, amount: 20_000_000, method: "cash", paidAt: 0, undoToken, undoUntil: 1,
    });
    const state = spendUndo(
      run([
        { kind: "card", callId: "c1", card: recorded("p1") },
        { kind: "card", callId: "c2", card: recorded("p2") },
        { kind: "card", callId: "undo", card: { type: "payment", step: "undone", patient: PATIENT, amount: 20_000_000 } },
      ]),
      "p1",
    );
    const tokens = state.items.map((i) => (i.kind === "card" && "undoToken" in i.card ? i.card.undoToken : undefined));
    assert.deepEqual(tokens, [null, "p2", undefined]);
  });

  test("a payment recorded in the form takes the place of the card that opened it (FR-113)", () => {
    const state = run([
      { kind: "card", callId: "c1", card: { type: "payment", step: "form", patient: PATIENT, reason: "refund", amount: null, method: null } },
      { kind: "text", text: "در فرم ثبت کنید" },
      {
        kind: "card",
        callId: "c1",
        card: { type: "payment", step: "recorded", kind: "refund", patient: PATIENT, amount: 5, method: "pos", paidAt: 0, undoToken: null, undoUntil: null },
      },
    ]);
    assert.deepEqual(
      state.items.map((i) => (i.kind === "card" && i.card.type === "payment" ? i.card.step : i.kind)),
      ["recorded", "assistant"],
    );
  });

  test("the status line lasts until the turn says something (FR-44)", () => {
    const working = run([{ kind: "working", tool: "search_patients" }]);
    assert.equal(working.working, "search_patients");
    assert.equal(workingKey(working.working ?? ""), "assistant.working.search_patients");
    assert.equal(applyEvent(working, { kind: "text", text: "x" }).working, null);
    assert.equal(applyEvent(working, { kind: "notice", key: "k", retry: false }).working, null);
  });

  test("each tool run stays in the transcript as a step line", () => {
    const state = run([
      { kind: "sent", text: "x" },
      { kind: "working", tool: "search_patients" },
      { kind: "working", tool: "create_appointment" },
      { kind: "text", text: "y" },
    ]);
    assert.deepEqual(
      state.items.map((i) => (i.kind === "step" ? i.tool : i.kind)),
      ["user", "search_patients", "create_appointment", "assistant"],
    );
  });

  test("only the latest notice may offer a retry (AC-62)", () => {
    const failed = run([{ kind: "notice", key: "assistant.reasons.unreachable", retry: true }]);
    assert.equal(retryOffered(failed), true);
    assert.equal(retryOffered(applyEvent(failed, { kind: "text", text: "x" })), false);
    assert.equal(retryOffered(run([{ kind: "notice", key: "assistant.reasons.ai_disabled", retry: false }])), false);
  });

  test("an ended conversation stays readable (AC-83)", () => {
    const state = run([{ kind: "sent", text: "سلام" }, { kind: "ended" }]);
    assert.equal(state.ended, true);
    assert.equal(state.items.length, 1);
  });
});

describe("fromStored", () => {
  test("cards come back as their tool and outcome only (FR-13)", () => {
    const state = fromStored([
      { kind: "user", text: "سلام", images: 2, tool: "", outcome: "" },
      { kind: "card", text: "", images: 0, tool: "create_appointment", outcome: "succeeded" },
      { kind: "assistant", text: "انجام شد", images: 0, tool: "", outcome: "" },
    ]);
    assert.deepEqual(state.items, [
      { id: 1, kind: "user", text: "سلام", images: 2, photos: [] },
      { id: 2, kind: "past", tool: "create_appointment", outcome: "succeeded" },
      { id: 3, kind: "assistant", text: "انجام شد" },
    ]);
    const next = applyEvent(state, { kind: "sent", text: "x" }).items;
    assert.deepEqual(next[next.length - 1], { id: 4, kind: "user", text: "x", images: 0, photos: [] });
  });
});

test("fromOpened shows the stored messages, then the live turns with their waiting card", () => {
  const card: AssistantCard = { type: "chooser", asks: "whichPatient", rows: [], noneToken: "t" };
  const stored = { kind: "user", text: "سلام", images: 0, tool: "", outcome: "" };
  const state = fromOpened({ messages: [stored], live: [{ kind: "sent", text: "نوبت بزن" }, { kind: "card", callId: "c1", card }] });
  assert.deepEqual(
    state.items.map((item) => item.kind),
    ["user", "user", "card"],
  );
  assert.deepEqual(state.items[2], { id: 3, kind: "card", callId: "c1", card });
});
