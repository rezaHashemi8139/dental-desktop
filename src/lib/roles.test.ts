import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { grant, revoke, type Permission, type PermissionCatalog } from "./roles.ts";

/** The part of the catalog in src-tauri/src/roles.rs that the assistant's appointment permissions touch. */
const CATALOG: PermissionCatalog = {
  permissions: [
    { key: "patients.view", requires: [] },
    { key: "appointments.view", requires: ["patients.view"] },
    { key: "appointments.create", requires: ["appointments.view"] },
    { key: "appointments.edit", requires: ["appointments.view"] },
    { key: "appointments.cancel", requires: ["appointments.view"] },
    { key: "ai.use", requires: [] },
    { key: "ai.patients.search", requires: ["ai.use"], paired: "patients.view" },
    { key: "ai.appointments.view", requires: ["ai.use"], paired: "appointments.view" },
    {
      key: "ai.appointments.create",
      requires: ["ai.use", "ai.patients.search", "ai.appointments.view"],
      paired: "appointments.create",
    },
    { key: "ai.appointments.edit", requires: ["ai.use", "ai.appointments.view"], paired: "appointments.edit" },
    { key: "ai.appointments.cancel", requires: ["ai.use", "ai.appointments.view"], paired: "appointments.cancel" },
  ],
  templates: [],
};

const APP: Permission[] = ["patients.view", "appointments.view", "appointments.create", "appointments.edit", "appointments.cancel"];

describe("the assistant's ticks in the role form", () => {
  test("a tick brings the assistant permissions it needs", () => {
    const brought = (key: Permission) => grant(CATALOG, APP, [key]).filter((granted) => !APP.includes(granted));
    assert.deepEqual(brought("ai.appointments.create"), ["ai.use", "ai.patients.search", "ai.appointments.view", "ai.appointments.create"]);
    assert.deepEqual(brought("ai.appointments.edit"), ["ai.use", "ai.appointments.view", "ai.appointments.edit"]);
    assert.deepEqual(brought("ai.appointments.cancel"), ["ai.use", "ai.appointments.view", "ai.appointments.cancel"]);
  });

  test("a tick never brings an app permission", () => {
    assert.deepEqual(grant(CATALOG, ["patients.view"], ["ai.appointments.create"]).filter((key) => !key.startsWith("ai.")), ["patients.view"]);
  });

  test("taking away what others need takes them away too", () => {
    const all = grant(CATALOG, APP, ["ai.appointments.create", "ai.appointments.edit", "ai.appointments.cancel"]);
    assert.deepEqual(revoke(CATALOG, all, ["ai.appointments.view"]), [...APP, "ai.use", "ai.patients.search"]);
    assert.deepEqual(
      revoke(CATALOG, all, ["ai.patients.search"]),
      all.filter((key) => key !== "ai.patients.search" && key !== "ai.appointments.create"),
    );
  });
});
