// Explicit release export only. Neither product reads the other's checkout at build/runtime.
// Projects the reviewed Agent client compatibility contract onto the public
// fields the Router share market shows. Evidence, tests, receipts and the
// limitation notes stay in the Server: they are engineering records, not
// buyer-facing text.
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";
import path from "node:path";
import assert from "node:assert/strict";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = (name) => JSON.parse(readFileSync(path.join(root, name), "utf8"));
const hash = (value) => createHash("sha256").update(value).digest("hex");
const clients = read("assets/contract/agent-clients.json");
const compatibility = read("assets/contract/provider-client-compatibility.json");

const families = clients.families
  .filter((family) => family.key !== "other")
  .map(({ key, displayName, routerAgentKey }) => ({ key, displayName, agentKey: routerAgentKey ?? null }));
const familyKeys = new Set(families.map((family) => family.key));
const entries = compatibility.entries.map((entry) => {
  assert(familyKeys.has(entry.client), `unknown client ${entry.client}`);
  assert(/^[a-z0-9_]+$/.test(entry.providerType), `providerType ${entry.providerType}`);
  return {
    providerType: entry.providerType,
    app: entry.surface,
    client: entry.client,
    clientVersion: entry.clientVersion,
    status: entry.status,
    verificationLevel: entry.verificationLevel,
    ...(entry.verifiedAt ? { verifiedAt: entry.verifiedAt } : {}),
  };
});
const payload = { schemaVersion: 1, families, entries };
const catalogVersion = hash(JSON.stringify(payload));
const catalog = `${JSON.stringify({ ...payload, catalogVersion }, null, 2)}\n`;

const outputs = new Map([[path.join(root, "assets/generated/agent-client-compatibility.json"), catalog]]);
const exportIndex = process.argv.indexOf("--export-router");
if (exportIndex >= 0) {
  assert(process.argv[exportIndex + 1], "--export-router requires an explicit checkout path");
  outputs.set(path.resolve(process.argv[exportIndex + 1], "frontend/lib/generated/agent-client-compatibility.json"), catalog);
}
for (const [target, content] of outputs) {
  if (process.argv.includes("--check")) assert.equal(readFileSync(target, "utf8"), content, `${target} is stale`);
  else { mkdirSync(path.dirname(target), { recursive: true }); writeFileSync(target, content); }
}
console.log(`Agent client compatibility: ${entries.length} entries, ${families.length} clients, ${catalogVersion.slice(0, 12)}`);
