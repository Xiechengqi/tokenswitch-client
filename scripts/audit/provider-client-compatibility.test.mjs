import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import {
  ROUTER_AGENT_KEYS,
  auditAgentClients,
  auditAll,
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
    (doc) => { doc.families[2].routerAgentKey = "workbuddy"; },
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
