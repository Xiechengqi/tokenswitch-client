#!/usr/bin/env node
// Audits the agent client registry and the Provider x client compatibility
// contract against the Rust source, the Provider requirements and the evidence
// docs. Usage: node scripts/audit/audit-provider-client-compatibility.mjs [--check]
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const repoRoot = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));
export const agentClientsPath = "assets/contract/agent-clients.json";
export const compatibilityPath = "assets/contract/provider-client-compatibility.json";
const requirementsPath = "assets/contract/server-provider-requirements.json";
const familySourcePath = "src/domain/usage/agent_client.rs";

/** Keys of the Router's `agent_detect::AgentKey`. */
export const ROUTER_AGENT_KEYS = ["claude-code", "codex", "grok", "agy", "opencode", "pi", "codebuddy", "workbuddy", "freehand"];
export const STATUSES = ["supported", "partial", "known_issue", "unsupported"];
export const VERIFICATION_LEVELS = [
  "fixture_verified",
  "replay_verified",
  "controlled_verified",
  "live_verified",
];
/** Same rule as `normalize_client_version` in Rust. */
const VERSION_PATTERN = /^[0-9][0-9A-Za-z.+-]{0,31}$/;
const DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;

function readJson(root, relative) {
  return JSON.parse(fs.readFileSync(path.join(root, relative), "utf8"));
}

export function loadAgentClients(root = repoRoot) {
  return readJson(root, agentClientsPath);
}

export function loadProviderClientCompatibility(root = repoRoot) {
  return readJson(root, compatibilityPath);
}

/** Serde keys of `AgentClientFamily`, in declaration order. */
export function rustFamilyKeys(root = repoRoot) {
  const source = fs.readFileSync(path.join(root, familySourcePath), "utf8");
  const body = source.match(/pub enum AgentClientFamily \{([\s\S]*?)\n\}/);
  assert(body, `${familySourcePath} must declare AgentClientFamily`);
  return [...body[1].matchAll(/#\[serde\(rename = "([^"]+)"\)\]/g)].map((match) => match[1]);
}

/** Every `fn name` under `src`, so contract test references cannot rot. */
export function rustFunctionNames(root = repoRoot) {
  const names = new Set();
  const visit = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) visit(full);
      else if (entry.name.endsWith(".rs")) {
        for (const match of fs.readFileSync(full, "utf8").matchAll(/\bfn ([A-Za-z0-9_]+)/g)) {
          names.add(match[1]);
        }
      }
    }
  };
  visit(path.join(root, "src"));
  return names;
}

/** Heading lines of each referenced doc, read on demand. */
export function docHeadingReader(root = repoRoot) {
  const cache = new Map();
  return (doc) => {
    if (!cache.has(doc)) {
      const file = path.join(root, doc);
      cache.set(
        doc,
        fs.existsSync(file)
          ? new Set(
              fs
                .readFileSync(file, "utf8")
                .split("\n")
                .filter((line) => line.startsWith("#"))
                .map((line) => line.trimEnd()),
            )
          : null,
      );
    }
    return cache.get(doc);
  };
}

function assertLocalized(value, where) {
  assert(value && typeof value === "object", `${where} must have en and zh`);
  for (const lang of ["en", "zh"]) {
    assert(
      typeof value[lang] === "string" && value[lang].trim().length > 0,
      `${where}.${lang} must be non-empty`,
    );
  }
}

function assertDate(value, where) {
  assert(typeof value === "string" && DATE_PATTERN.test(value), `${where} must be YYYY-MM-DD`);
  const date = new Date(`${value}T00:00:00Z`);
  assert(
    !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === value,
    `${where} is not a calendar date`,
  );
}

function assertDocReference(reference, headings, where) {
  assert(reference && typeof reference === "object", `${where} must be an object`);
  assert(
    typeof reference.doc === "string" &&
      reference.doc.startsWith("docs/") &&
      reference.doc.endsWith(".md") &&
      path.posix.normalize(reference.doc) === reference.doc &&
      !reference.doc.split("/").includes(".."),
    `${where}.doc must be a Markdown file under docs/`,
  );
  const lines = headings(reference.doc);
  assert(lines, `${where}.doc ${reference.doc} does not exist`);
  assert(
    typeof reference.heading === "string" && lines.has(reference.heading),
    `${where}.heading is not a heading in ${reference.doc}: ${reference.heading}`,
  );
}

export function auditAgentClients(document, { familyKeys, routerAgentKeys = ROUTER_AGENT_KEYS } = {}) {
  assert.equal(document.schemaVersion, 1);
  assert.equal(document.authority, familySourcePath);
  assert(Array.isArray(document.families) && document.families.length > 0, "families must be listed");
  const keys = document.families.map((family) => family.key);
  assert.deepEqual(keys, familyKeys, "agent client families must match AgentClientFamily keys and order");
  assert.equal(keys.at(-1), "other", "other must be the last family");
  const routerKeys = new Set();
  for (const family of document.families) {
    const where = `agent client ${family.key}`;
    assert(typeof family.displayName === "string" && family.displayName.trim(), `${where} needs a displayName`);
    if (family.routerAgentKey !== null) {
      assert(
        routerAgentKeys.includes(family.routerAgentKey),
        `${where} routerAgentKey ${family.routerAgentKey} is not a Router agent_detect key`,
      );
      assert(!routerKeys.has(family.routerAgentKey), `${where} repeats routerAgentKey`);
      routerKeys.add(family.routerAgentKey);
    }
    assertLocalized(family.detection, `${where}.detection`);
  }
  return { families: keys.length, routerMapped: routerKeys.size };
}

export const CAPABILITIES = [
  "model_catalog", "basic_generation", "streaming", "tool_calling", "tool_result",
  "multi_turn", "session_resume", "image_input", "reasoning",
];

// More specific evidence wins. Then prefer recent reviews and compare
// numeric version components so that 1.10.0 sorts ahead of 1.9.0.
const compareVersion = new Intl.Collator("en", { numeric: true });
const specificity = (entry) => Number(!!entry.site) + Number(!!entry.profileId) + Number(!!entry.minClientVersion);
export function compareReviews(a, b) {
  return specificity(b) - specificity(a) ||
    b.verifiedAt.localeCompare(a.verifiedAt) ||
    compareVersion.compare(b.clientVersion, a.clientVersion) ||
    STATUSES.indexOf(b.status) - STATUSES.indexOf(a.status) ||
    JSON.stringify(a).localeCompare(JSON.stringify(b), "en");
}

export function providerSurfaces(root = repoRoot) {
  const registry = readJson(root, "assets/contract/provider-registry.json");
  const profiles = new Map(registry.profiles.map((p) => [p.profileId, p]));
  return registry.families.flatMap(({ familyId, surfaces }) =>
    surfaces.flatMap(({ app, profileId }) => {
      const profile = profiles.get(profileId);
      assert.equal(profile?.app, app, profileId);
      if (profile.creationPolicy !== "create_allowed") return [];
      return [{ familyId, app, profileId, providerType: profile.compatibilityProviderType ?? null }];
    }),
  );
}

export function auditProtocols(protocols, clients) {
  assert.equal(protocols.schemaVersion, 1);
  assert.deepEqual(protocols.apps, { messages: "claude", responses: "codex", chat: "codex", generateContent: "gemini" });
  assert.deepEqual(Object.keys(protocols.clients).sort(), clients.families.map((f) => f.key).filter((k) => k !== "other").sort());
  for (const [key, values] of Object.entries(protocols.clients)) {
    assert(Array.isArray(values) && new Set(values).size === values.length, key);
    for (const protocol of values) assert(Object.hasOwn(protocols.apps, protocol), key);
  }
}

export function auditProviderClientCompatibility(
  document,
  { clients, requirements, functionNames, headings, surfaces = providerSurfaces(),
    protocols = readJson(repoRoot, "assets/contract/agent-client-protocols.json") },
) {
  assert.equal(document.schemaVersion, 2);
  auditProtocols(protocols, clients);
  assert.deepEqual(document.statuses, STATUSES);
  assert.deepEqual(document.verificationLevels, VERIFICATION_LEVELS);
  assertDocReference(
    { doc: document.authority, heading: "# Agent Client Compatibility" },
    headings,
    "authority",
  );
  assert(Array.isArray(document.entries), "entries must be an array");
  const providerApps = new Map(requirements.providerTypes.map((item) => [item.id, item.apps]));
  const clientKeys = new Set(clients.families.map((family) => family.key));
  const seen = new Set();
  const allowed = new Set([
    "familyId", "profileId", "protocol", "site", "minClientVersion",
    "publicLimitations", "capabilities",
    "providerType",
    "surface",
    "client",
    "clientVersion",
    "status",
    "verificationLevel",
    "verifiedAt",
    "tests",
    "evidence",
    "receipt",
    "limitations",
  ]);
  for (const [index, entry] of document.entries.entries()) {
    const where = `entry ${index} (${entry.providerType}/${entry.surface}/${entry.client}@${entry.clientVersion})`;
    for (const key of Object.keys(entry)) assert(allowed.has(key), `${where} has unknown field ${key}`);
    const apps = providerApps.get(entry.providerType);
    assert(apps, `${where} providerType is not in server-provider-requirements`);
    assert(apps.includes(entry.surface), `${where} surface is not an App of ${entry.providerType}`);
    assert(clientKeys.has(entry.client) && entry.client !== "other", `${where} client is not a known agent client`);
    assert(
      typeof entry.clientVersion === "string" && VERSION_PATTERN.test(entry.clientVersion),
      `${where} clientVersion must be a stored version string`,
    );
    const binding = surfaces.find((s) => s.familyId === entry.familyId && s.app === entry.surface);
    assert(binding && binding.providerType === entry.providerType, `${where} familyId / providerType mismatch`);
    if ("profileId" in entry) assert.equal(entry.profileId, binding.profileId, `${where} profileId mismatch`);
    assert(protocols.clients[entry.client].includes(entry.protocol) && protocols.apps[entry.protocol] === entry.surface,
      `${where} protocol mismatch`);
    if ("site" in entry) {
      assert(["cn", "intl"].includes(entry.site) && ["workbuddy_oauth", "codebuddy_oauth"].includes(entry.providerType), `${where} site`);
    }
    if ("minClientVersion" in entry) {
      assert(typeof entry.minClientVersion === "string" && /^\d{1,6}\.\d{1,6}\.\d{1,6}$/.test(entry.minClientVersion), `${where} minClientVersion`);
    }
    assert(Array.isArray(entry.capabilities) && entry.capabilities.every((key) => CAPABILITIES.includes(key))
      && new Set(entry.capabilities).size === entry.capabilities.length, `${where} capabilities`);
    assertLocalized(entry.publicLimitations, `${where}.publicLimitations`);
    assert.deepEqual(Object.keys(entry.publicLimitations).sort(), ["en", "zh"]);
    for (const value of Object.values(entry.publicLimitations)) {
      assert(value.length <= 200 && !/https?:|@|[\r\n<>]|\b[\da-f]{8}-[\da-f-]{27}\b/i.test(value), `${where} unsafe publicLimitations`);
    }
    const identity = [entry.familyId, entry.surface, entry.profileId, entry.site, entry.minClientVersion,
      entry.protocol, entry.client, entry.clientVersion].join("\u0000");
    assert(!seen.has(identity), `${where} is listed twice`);
    seen.add(identity);
    assert(STATUSES.includes(entry.status), `${where} status is unknown`);
    assert(VERIFICATION_LEVELS.includes(entry.verificationLevel), `${where} verificationLevel is unknown`);
    assertDate(entry.verifiedAt, `${where}.verifiedAt`);
    assert(Array.isArray(entry.tests), `${where}.tests must be an array`);
    if (entry.status !== "unsupported") {
      assert(entry.tests.length > 0, `${where} needs at least one regression test`);
    }
    for (const name of entry.tests) {
      assert(functionNames.has(name), `${where} test ${name} does not exist under src`);
    }
    assert(Array.isArray(entry.evidence) && entry.evidence.length > 0, `${where} needs evidence`);
    entry.evidence.forEach((reference, at) => assertDocReference(reference, headings, `${where}.evidence[${at}]`));
    if (entry.verificationLevel === "live_verified") {
      assert(entry.receipt, `${where} is live_verified without a receipt`);
      assertDocReference(entry.receipt, headings, `${where}.receipt`);
      assert(
        typeof entry.receipt.summary === "string" && entry.receipt.summary.trim(),
        `${where}.receipt needs a summary`,
      );
    } else {
      assert.equal(entry.receipt, undefined, `${where} has a receipt but is not live_verified`);
    }
    assertLocalized(entry.limitations, `${where}.limitations`);
  }
  return { entries: document.entries.length };
}

function cell(text) {
  return String(text).replaceAll("|", "\\|").replaceAll("\n", " ");
}

/** Markdown section embedded in `docs/provider/coverage.md`. */
export function renderProviderClientCompatibility(document, clients) {
  const names = new Map(clients.families.map((family) => [family.key, family.displayName]));
  const lines = [
    "## Agent client compatibility",
    "",
    `Source: \`${compatibilityPath}\`. States and promotion rules: \`${document.authority}\`.`,
    "",
    "| Family / ProviderType | App / protocol | Client | Version | Status | Verification | Verified | Limitations |",
    "| --- | --- | --- | --- | --- | --- | --- | --- |",
  ];
  for (const entry of document.entries) {
    lines.push(
      `| \`${entry.familyId} / ${entry.providerType}\` | ${entry.surface} / ${entry.protocol} | ${cell(names.get(entry.client))} | ${entry.clientVersion} | ${entry.status} | ${entry.verificationLevel} | ${entry.verifiedAt} | ${cell(entry.limitations.en)} |`,
    );
  }
  lines.push("");
  return lines;
}

export function auditAll(root = repoRoot) {
  const clients = loadAgentClients(root);
  const compatibility = loadProviderClientCompatibility(root);
  const clientSummary = auditAgentClients(clients, { familyKeys: rustFamilyKeys(root) });
  const compatibilitySummary = auditProviderClientCompatibility(compatibility, {
    clients,
    requirements: readJson(root, requirementsPath),
    surfaces: providerSurfaces(root),
    protocols: readJson(root, "assets/contract/agent-client-protocols.json"),
    functionNames: rustFunctionNames(root),
    headings: docHeadingReader(root),
  });
  return { clients, compatibility, summary: { ...clientSummary, ...compatibilitySummary } };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { summary } = auditAll();
  console.log("provider client compatibility ok:", summary);
}
