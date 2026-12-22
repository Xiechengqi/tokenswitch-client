#!/usr/bin/env node
// Install a completed loopback run only after it passes the release contract.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { basename } from "node:path";
import { auditCodexServerProbe } from "../audit/codex-server-probe-contract.mjs";

if (process.argv.length !== 3) {
  throw new Error("Usage: node scripts/bench/record-codex-server-probe.mjs <probe-output.json>");
}

const asset = (name) => new URL(`../../assets/contract/${name}`, import.meta.url);
const read = (file) => JSON.parse(readFileSync(file, "utf8"));
const report = read(process.argv[2]);
auditCodexServerProbe(report, read(asset("codex-r4-compression-probe.json")));

const ledgerFile = asset("codex-reference-delta.json");
const ledger = read(ledgerFile);
const review = ledger.r4Reviews.find((row) => row.id === "R4-CORE-03");
assert.equal(review.measurement.path, "assets/contract/codex-r4-server-probe.json");
assert.equal(review.measurement.evidenceState, report.evidenceState);

// Preserve the binary digest without publishing the machine's checkout path.
report.testBinary = basename(report.testBinary);
const bytes = JSON.stringify(report, null, 2) + "\n";
review.measurement.sha256 = createHash("sha256").update(bytes).digest("hex");
writeFileSync(asset("codex-r4-server-probe.json"), bytes);
writeFileSync(ledgerFile, JSON.stringify(ledger, null, 2) + "\n");
console.log(`Recorded ${report.results.length} Codex loopback cases from ${report.capturedAt}`);
