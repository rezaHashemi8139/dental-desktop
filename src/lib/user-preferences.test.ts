import assert from "node:assert/strict";
import { test } from "node:test";
import { rememberForUser, switchUser, userPreference } from "./user-preferences.ts";

const storage = new Map<string, string>();
Object.defineProperty(globalThis, "localStorage", {
  value: {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
  },
});

/** A setting whose valid values are not empty. */
function setting(key: string, value: string) {
  const store = { value };
  userPreference({
    key,
    current: () => store.value,
    apply: (saved) => {
      if (saved) store.value = saved;
      return saved !== "";
    },
  });
  return store;
}

test("each user gets their own settings back, also of a store that loads after the login", () => {
  storage.set("early:ana", "ana's").set("late:ana", "ana's").set("late:ben", "ben's");
  const early = setting("early", "last user's");
  assert.equal(early.value, "last user's");

  switchUser("ana");
  const late = setting("late", "last user's");
  assert.deepEqual([early.value, late.value], ["ana's", "ana's"]);

  switchUser("ben");
  assert.deepEqual([early.value, late.value], ["ana's", "ben's"]);
  assert.equal(storage.get("early:ben"), "ana's");

  rememberForUser("late", "new");
  switchUser("ana");
  assert.equal(late.value, "ana's");
  switchUser("ben");
  assert.equal(late.value, "new");
});

test("a store that loads after the login keeps its value for a user without a valid one", () => {
  switchUser("carl");
  storage.set("broken:carl", "");
  assert.equal(setting("broken", "default").value, "default");
  assert.equal(storage.get("broken:carl"), "default");
});
