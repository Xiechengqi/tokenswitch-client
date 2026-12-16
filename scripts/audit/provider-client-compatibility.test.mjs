import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { compatibilityMatrix } from "../clients/compatibility-matrix.mjs";

import {
  ROUTER_AGENT_KEYS,
  auditAgentClients,
  auditAll,
  compareReviews,
  auditProviderClientCompatibility,
  docHeadingReader,
  loadAgentClients,
  loadProviderClientCompatibility,
  renderProviderClientCompatibility,
  repoRoot,
  rustFamilyKeys,
  rustFunctionNames,
} from "./audit-provider-client-compatibility.mjs";

const requirements = JSON.parse(
  fs.readFileSync(path.join(repoRoot, "assets/contract/server-provider-requirements.json"), "utf8"),
);
const functionNames = rustFunctionNames();
const headings = docHeadingReader();

function auditCompatibility(mutate) {
  const clients = loadAgentClients();
  const document = loadProviderClientCompatibility();
  mutate(document, clients);
  return auditProviderClientCompatibility(document, { clients, requirements, functionNames, headings });
}

test("agent client registry and compatibility contract pass against the repository", () => {
  const { summary } = auditAll();
  assert.equal(summary.families, rustFamilyKeys().length);
  assert.equal(summary.routerMapped, ROUTER_AGENT_KEYS.length);
  assert(summary.entries > 0);
});

test("agent client registry must follow the Rust families and Router keys", () => {
  const familyKeys = rustFamilyKeys();
  for (const mutate of [
    (doc) => doc.families.reverse(),
    (doc) => doc.families.pop(),
    (doc) => { doc.families[0].key = "claude"; },
    (doc) => { doc.families[2].routerAgentKey = "unknown-agent"; },
    (doc) => { doc.families[1].routerAgentKey = "claude-code"; },
    (doc) => { doc.families[0].detection.zh = ""; },
    (doc) => { doc.families[0].displayName = " "; },
  ]) {
    const document = loadAgentClients();
    mutate(document);
    assert.throws(() => auditAgentClients(document, { familyKeys }));
  }
});

test("compatibility entries must reference real providers, clients, tests and evidence", () => {
  for (const [mutate, pattern] of [
    [(doc) => { doc.entries[0].providerType = "devin"; }, /providerType/],
    [(doc) => { doc.entries[0].familyId = "family.claude_oauth"; }, /familyId/],
    [(doc) => { doc.entries[0].profileId = "codex.devin_oauth"; }, /profileId/],
    [(doc) => { doc.entries[0].site = "cn"; }, /site/],
    [(doc) => { doc.entries[0].protocol = "chat"; }, /protocol/],
    [(doc) => { doc.entries[0].publicLimitations.zh = "https://private.invalid/"; }, /unsafe/],
    [(doc) => { doc.entries[0].publicLimitations.en = ""; }, /publicLimitations/],
    [(doc) => { doc.entries[0].minClientVersion = "1.x"; }, /minClientVersion/],
    [(doc) => { doc.entries[0].capabilities = ["fake"]; }, /capabilities/],
    [(doc) => { doc.entries[0].capabilities = ["tool_result", "tool_result"]; }, /capabilities/],
    [(doc) => { doc.entries[0].surface = "gemini"; }, /surface/],
    [(doc) => { doc.entries[0].client = "other"; }, /client/],
    [(doc) => { doc.entries[0].client = "cursor"; }, /client/],
    [(doc) => { doc.entries[0].clientVersion = "latest"; }, /clientVersion/],
    [(doc) => { doc.entries[0].clientVersion = `1.${"0".repeat(31)}`; }, /clientVersion/],
    [(doc) => { doc.entries[0].status = "works"; }, /status/],
    [(doc) => { doc.entries[0].verificationLevel = "verified"; }, /verificationLevel/],
    [(doc) => { doc.entries[0].verifiedAt = "2026-02-30"; }, /calendar date/],
    [(doc) => { doc.entries[0].verifiedAt = "10 Dec 2026"; }, /YYYY-MM-DD/],
    [(doc) => { doc.entries[0].tests = []; }, /regression test/],
    [(doc) => { doc.entries[0].tests.push("devin_test_that_was_renamed"); }, /does not exist/],
    [(doc) => { doc.entries[0].evidence = []; }, /needs evidence/],
    [(doc) => { doc.entries[0].evidence[0].heading += " "; }, /not a heading/],
    [(doc) => { doc.entries[0].evidence[0].doc = "docs/provider/missing.md"; }, /does not exist/],
    [(doc) => { doc.entries[0].evidence[0].doc = "../secrets.md"; }, /under docs/],
    [(doc) => { doc.entries[0].evidence[0].doc = "docs/../../secrets.md"; }, /under docs/],
    [(doc) => { doc.entries[0].limitations.en = ""; }, /limitations/],
    [(doc) => { doc.entries[0].qualifier = "x"; }, /unknown field/],
    [(doc) => { doc.entries.push(structuredClone(doc.entries[0])); }, /listed twice/],
    [(doc) => { doc.verificationLevels.reverse(); }, /./],
  ]) {
    assert.throws(() => auditCompatibility(mutate), pattern);
  }
});

test("only live_verified entries carry a receipt, and they must", () => {
  const live = (doc) => doc.entries.findIndex((entry) => entry.verificationLevel === "live_verified");
  const notLive = (doc) => doc.entries.findIndex((entry) => entry.verificationLevel !== "live_verified");
  assert.throws(() => auditCompatibility((doc) => { delete doc.entries[live(doc)].receipt; }), /without a receipt/);
  assert.throws(() => auditCompatibility((doc) => { doc.entries[live(doc)].receipt.summary = ""; }), /summary/);
  assert.throws(
    () => auditCompatibility((doc) => { doc.entries[live(doc)].receipt.heading = "### Missing"; }),
    /not a heading/,
  );
  assert.throws(
    () => auditCompatibility((doc) => {
      const index = notLive(doc);
      doc.entries[index].receipt = structuredClone(doc.entries[live(doc)].receipt);
    }),
    /not live_verified/,
  );
  assert.throws(
    () => auditCompatibility((doc) => { doc.entries[notLive(doc)].verificationLevel = "live_verified"; }),
    /without a receipt/,
  );
});

test("unsupported entries may omit regression tests", () => {
  assert.doesNotThrow(() =>
    auditCompatibility((doc) => {
      const entry = doc.entries.find((item) => item.verificationLevel !== "live_verified");
      entry.status = "unsupported";
      entry.tests = [];
    }),
  );
});

test("rendered table escapes cell text and keeps every entry", () => {
  const clients = loadAgentClients();
  const document = loadProviderClientCompatibility();
  document.entries[0].limitations.en = "a | b\nc";
  const lines = renderProviderClientCompatibility(document, clients);
  const rows = lines.filter((line) => line.startsWith("| `"));
  assert.equal(rows.length, document.entries.length);
  assert(rows[0].endsWith("| a \\| b c |"));
});

test("order reviews by scope, date and numeric version without hiding regressions", () => {
  const original = { clientVersion: "1.9.0", verifiedAt: "2026-11-30", status: "supported" };
  const upgrade = { ...original, clientVersion: "1.10.0", status: "known_issue" };
  const newer = { ...original, verifiedAt: "2026-12-01", status: "unsupported" };
  const scoped = { ...original, site: "cn" };
  const expected = [scoped, newer, upgrade, original];
  assert.deepEqual([original, newer, scoped, upgrade].sort(compareReviews), expected);
  assert.deepEqual([...expected].reverse().sort(compareReviews), expected);
});

test("the offline verification matrix covers every record and leaves candidates unverified", () => {
  const rows = compatibilityMatrix();
  assert.equal(rows.reduce((sum, row) => sum + row.evidence.length, 0), loadProviderClientCompatibility().entries.length);
  assert(rows.some((row) => row.familyId === "family.openai_oauth" && row.client === "pi" && !row.evidence.length));
  assert(rows.some((row) => row.familyId === "family.devin_oauth" && row.client === "pi" && row.evidence.length));
  assert(!rows.some((row) => row.familyId === "family.antigravity_oauth" || row.client === "other"));
});
