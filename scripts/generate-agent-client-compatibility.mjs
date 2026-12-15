// Explicit release export only. Neither product reads the other's checkout at build/runtime.
// Projects the reviewed Agent client compatibility contract onto the public
// fields the Router share market shows. Evidence, tests, receipts and the
// limitation notes stay in the Server: they are engineering records, not
// buyer-facing text.
import { existsSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import path from "node:path";
import assert from "node:assert/strict";
import { auditAll, compareReviews, providerSurfaces } from "./audit/audit-provider-client-compatibility.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const read = (name) => JSON.parse(readFileSync(path.join(root, name), "utf8"));
const hash = (value) => createHash("sha256").update(value).digest("hex");
const { clients, compatibility } = auditAll();
const protocols = read("assets/contract/agent-client-protocols.json");
const surfaces = providerSurfaces();
const families = clients.families
  .filter((family) => family.key !== "other")
  .map(({ key, displayName, routerAgentKey }) => ({
    key, displayName, agentKey: routerAgentKey ?? null, protocols: protocols.clients[key],
  }));
const entries = compatibility.entries.map((entry) => ({
  familyId: entry.familyId,
  providerType: entry.providerType,
  app: entry.surface,
  profileId: entry.profileId,
  protocol: entry.protocol,
  site: entry.site,
  minClientVersion: entry.minClientVersion,
  client: entry.client,
  clientVersion: entry.clientVersion,
  status: entry.status,
  verificationLevel: entry.verificationLevel,
  verifiedAt: entry.verifiedAt,
  capabilities: entry.capabilities,
  publicLimitations: { en: entry.publicLimitations.en, zh: entry.publicLimitations.zh },
})).sort(compareReviews);
const payload = { schemaVersion: 2, families, protocols: protocols.apps, surfaces, entries };
const catalogVersion = hash(JSON.stringify(payload));
export const catalog = { ...payload, catalogVersion };

// The README exporter also publishes these exact bytes in the same pass.
export function publishCompatibility(extraFiles = () => []) {
  const { values } = parseArgs({
    options: { check: { type: "boolean" }, "export-router": { type: "string" } },
  });
  const checkout = values["export-router"];
  const targets = new Map([[root, "assets/generated/agent-client-compatibility.json"]]);
  if (checkout !== undefined) {
    assert(checkout.trim(), "--export-router requires an explicit checkout path");
    const router = path.resolve(checkout);
    assert.notEqual(router, path.resolve(root), "expected a separate Router checkout");
    targets.set(router, "frontend/lib/generated/agent-client-compatibility.json");
  }
  // Prepare both trees before writing so a missing marker cannot cause a partial export.
  const outputs = new Map();
  for (const [dir, name] of targets) {
    outputs.set(path.join(dir, name), JSON.stringify(catalog, null, 2) + "\n");
    for (const [relative, content] of extraFiles(dir, dir !== root)) {
      outputs.set(path.join(dir, relative), content);
    }
  }
  for (const [target, content] of outputs) {
    const bytes = Buffer.from(content);
    if (existsSync(target) && readFileSync(target).equals(bytes)) continue;
    assert(!values.check, `${target} is missing or stale`);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, bytes);
  }
  console.log(`Agent client compatibility: ${entries.length} entries, ${families.length} clients, ${catalogVersion.slice(0, 12)}`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  publishCompatibility();
}
