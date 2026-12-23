import assert from "node:assert/strict";
import { test } from "node:test";
import type { Session } from "@/auth/session";
import { clearVisitSaved, getVisitSaved, keepsVisitSaved, showVisitSaved } from "./visit-saved.ts";

const user = (userId: string, locked = false) => ({ userId, locked }) as Session;

test("a saved visit's notice outlives only an update of the same unlocked user (SEC-F-021)", () => {
  assert.equal(keepsVisitSaved(user("a"), user("a")), true);
  assert.equal(keepsVisitSaved(user("a"), user("a", true)), false, "lock");
  assert.equal(keepsVisitSaved(user("a"), null), false, "logout or session ended");
  assert.equal(keepsVisitSaved(user("a"), user("b")), false, "another user");
  assert.equal(keepsVisitSaved(null, user("b")), false, "login");
});

test("clearing drops the notice from memory", () => {
  showVisitSaved({ patientId: "p", patientName: "name", lines: ["paid"] });
  assert.notEqual(getVisitSaved(), null);
  clearVisitSaved();
  assert.equal(getVisitSaved(), null);
});
