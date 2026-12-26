import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { ingressAndAccountInventory } from "./provider-profile-coverage.mjs";

const read = (file) => fs.readFileSync(new URL("../../" + file, import.meta.url), "utf8");
const managers = read("src/domain/accounts/managers.rs");
const registry = JSON.parse(read("assets/contract/provider-registry.json"));
const matrix = JSON.parse(read("tests/fixtures/gemini-ingress-v1.json"));

test("Gemini admission matches the Registry and keeps Muse generation-only", () => {
  const inventory = ingressAndAccountInventory(registry, matrix, managers);
  assert.match(inventory.gemini, /gemini\.muse_oauth/);
  assert.equal(inventory.managed, 16);
  assert.equal(inventory.stored, 24);
  for (const permission of ["countTokens", "embedContent"]) {
    const rows = structuredClone(matrix);
    rows.find((r) => r.profileId === "gemini.muse_oauth")[permission] = true;
    assert.throws(() => ingressAndAccountInventory(registry, rows, managers), /action/);
  }
  for (const profile of registry.profiles.filter((p) => p.app === "gemini" && p.creationPolicy === "existing_only")) {
    const changed = structuredClone(registry);
    Object.assign(changed.profiles.find((p) => p.profileId === profile.profileId),
      { visibility: "visible", creationPolicy: "create_allowed" });
    assert.throws(() => ingressAndAccountInventory(changed, matrix, managers), /ingress wire matrix/);
  }
});
