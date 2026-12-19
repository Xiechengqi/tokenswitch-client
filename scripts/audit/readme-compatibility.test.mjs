import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { catalog } from "../generate-agent-client-compatibility.mjs";
import { matrix, readmeAssets, replaceBlock } from "../generate-readme-compatibility.mjs";
import { compareReviews } from "./audit-provider-client-compatibility.mjs";

const read = (name) => readFileSync(new URL("../../" + name, import.meta.url));
// Synthetic scenarios need a supported, non-fixture template row. Newer partial
// reviews can sort ahead of it in the published catalog, so pin the status.
const sample = catalog.entries.find((e) => e.familyId === "family.devin_oauth" && e.client === "codex"
  && e.status === "supported");
const data = (...entries) => ({ ...catalog, entries: entries.sort(compareReviews) });
const row = (patch = {}) => ({ ...sample, ...patch });

test("the committed Chinese README and the local images are generated from the audited catalog", () => {
  const { block, files } = readmeAssets(catalog);
  const text = read("README.md").toString();
  assert.equal(replaceBlock(text, block), text);
  for (const [name, bytes] of files) assert.deepEqual(read(name), Buffer.from(bytes));
  const { rows, columns } = matrix(catalog);
  assert(rows.every((r) => r.clients.size > 0));
  assert(columns.every((c) => rows.some((r) => r.clients.has(c.key))));
  assert.equal(block.split("\n").filter((l) => l.startsWith("|")).length, rows.length ? rows.length + 2 : 0);
});

test("site-limited support stays on that site, with empty cells and no empty axes", () => {
  const scenario = data(
    row(), row({ client: "codebuddy", protocol: "chat" }),
    row({ familyId: "family.workbuddy_oauth", site: "cn", verificationLevel: "replay_verified" }),
    row({ familyId: "family.codebuddy_oauth", verificationLevel: "fixture_verified" }),
    row({ familyId: "family.opencode_zen", status: "partial" }),
    row({ familyId: "family.cursor_oauth" }),
  );
  const { rows, columns } = matrix(scenario);
  assert.deepEqual(rows.map((r) => r.label), ["Devin", "WorkBuddy（中国站）"]);
  assert.deepEqual(columns.map((c) => c.key), ["codex", "codebuddy"]);
  assert.match(readmeAssets(scenario).block, /中国站）\*\* \| <img [^>]*alt="✅"> \|  \|/);
  assert.equal(matrix(data(row({ site: "intl", familyId: "family.workbuddy_oauth" }))).rows[0].label, "WorkBuddy（国际站）");
});

test("an older success cannot override a newer regression, a gated review or mixed protocol results", () => {
  const old = row({ verifiedAt: "2025-01-01" });
  for (const change of [
    { status: "partial" }, { status: "known_issue" }, { status: "unsupported" },
    { verificationLevel: "fixture_verified" }, { minClientVersion: "2.0.0" },
  ]) {
    assert.equal(matrix(data(old, row(change))).rows.length, 0);
  }
  assert.equal(matrix(data(row({ client: "pi" }), row({ client: "pi", protocol: "chat", status: "partial" }))).rows.length, 0);
  assert.equal(matrix(data(old, row({ verificationLevel: "controlled_verified" }))).rows.length, 1);
  assert.match(matrix(data(row({ familyId: "family.openai_oauth" }))).rows[0].label, /OAuth/);
  assert.doesNotMatch(readmeAssets(data()).block, /<img|✅|\|/);
});

test("all creatable families can be displayed together with distinct credential or regional scopes", () => {
  // Synthetic successes only. The actual README uses the reviewed contract.
  const all = data(...catalog.surfaces.map((s) => {
    const protocol = Object.keys(catalog.protocols).find((p) => catalog.protocols[p] === s.app);
    const client = catalog.families.find((c) => c.protocols.includes(protocol)).key;
    return row({ ...s, client, protocol });
  }));
  const { rows } = matrix(all);
  assert.equal(rows.length, new Set(catalog.surfaces.map((s) => s.familyId)).size);
  const { block } = readmeAssets(all);
  assert.match(block, /百炼（中国站）/);
  assert.match(block, /百炼（国际站）/);
  assert.doesNotMatch(block, /Cursor|历史混合供应商|未识别供应商/);
});

test("every current Agent can gain a column with its local logo, and shared logos are deduplicated", () => {
  const all = data(...catalog.families.map((f) => row({ client: f.key })), row({ familyId: "family.workbuddy_oauth", site: "cn" }));
  const { files, block } = readmeAssets(all);
  assert.equal(block.match(/<br>/g).length, catalog.families.length);
  assert.equal(block.match(/workbuddy\.svg/g).length, 2);
  assert.equal([...files.keys()].filter((name) => name.endsWith("workbuddy.svg")).length, 1);
  assert.throws(() => matrix({ ...all, families: [...all.families, all.families[0]] }), /duplicate Agent/);
});

test("replace exactly one marked region and preserve surrounding content and line endings", () => {
  const { block } = readmeAssets(data(row()));
  const source = "before\r\n" + block.replaceAll("\n", "\r\n") + "\r\nafter";
  assert.equal(replaceBlock(source, block), source);
  for (const bad of ["unmarked", block + block, block.split("\n").reverse().join("\n")]) {
    assert.throws(() => replaceBlock(bad, block), /ordered pair/);
  }
});
