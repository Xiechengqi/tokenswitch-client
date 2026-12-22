// Offline comparison only. A passing comparison is not a live receipt or a grant.
import { readFileSync, statSync } from "node:fs";
import { pathToFileURL } from "node:url";

export const review = JSON.parse(readFileSync(
  new URL("../../assets/contract/buddy-identity-review.json", import.meta.url), "utf8"));

function requireInput(ok) {
  if (!ok) throw new Error("Invalid Buddy comparison input");
}
function fields(value, names) {
  requireInput(value && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).every(k => names.includes(k))
    && names.every(k => Object.hasOwn(value, k)));
}

const effortNames = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
function catalog(rows) {
  requireInput(Array.isArray(rows) && rows.length > 0 && rows.length <= 256);
  const result = new Map();
  for (const row of rows) {
    fields(row, ["id", "tools", "images", "context", "maxOutput", "efforts", "defaultEffort", "wire", "canDisable", "onlyReasoning"]);
    requireInput(typeof row.id === "string" && /^[a-z0-9][a-z0-9._-]{0,127}$/.test(row.id) && !result.has(row.id));
    requireInput([row.tools, row.images, row.canDisable, row.onlyReasoning].every(x => typeof x === "boolean"));
    requireInput([row.context, row.maxOutput].every(n => n === null || (Number.isSafeInteger(n) && n > 0)));
    requireInput(Array.isArray(row.efforts) && row.efforts.every(e => effortNames.includes(e))
      && row.efforts.length === new Set(row.efforts).size);
    requireInput(!row.canDisable || !row.onlyReasoning);
    requireInput(!row.efforts.includes("none") || row.canDisable);
    if (row.efforts.length) {
      requireInput(row.efforts.includes(row.defaultEffort) && ["reasoning_effort", "reasoning.effort"].includes(row.wire));
    } else {
      requireInput(row.defaultEffort === null && row.wire === null && !row.onlyReasoning && !row.canDisable);
    }
    result.set(row.id, row);
  }
  return result;
}

export function compareBuddyIdentity(input) {
  fields(input, ["baseline", "candidate", "checks"]);
  const { baseline, candidate, checks } = input;
  for (const sample of [baseline, candidate]) fields(sample, ["product", "site", "revision", "models"]);
  const binding = review.bindings.find(b => b.product === baseline.product && b.site === baseline.site);
  requireInput(binding && baseline.revision === binding.baseline
    && candidate.product === binding.product && candidate.site === binding.site
    && typeof candidate.revision === "string"
    && (candidate.revision === binding.comparison || (candidate.revision.startsWith(binding.product + ":cli:")
    && /^(codebuddy|workbuddy):cli:\d{1,4}\.\d{1,4}\.\d{1,6}:v[1-9]\d{0,2}$/.test(candidate.revision)))
    && candidate.revision !== binding.baseline);
  fields(checks, review.checks);
  requireInput(Object.values(checks).every(x => typeof x === "boolean"));
  const missingChecks = review.checks.filter(k => !checks[k]);
  const before = catalog(baseline.models);
  const after = catalog(candidate.models);
  let removed = 0, reduced = 0, reasoningChanges = 0;
  for (const [id, original] of before) {
    const next = after.get(id);
    if (!next) { removed++; continue; }
    if ((original.tools && !next.tools) || (original.images && !next.images)
      || (original.canDisable && !next.canDisable) || original.efforts.some(e => !next.efforts.includes(e))
      || ["context", "maxOutput"].some(k => (next[k] ?? 0) < (original[k] ?? 0))) reduced++;
    if (original.wire !== next.wire || original.defaultEffort !== next.defaultEffort
      || original.onlyReasoning !== next.onlyReasoning) reasoningChanges++;
  }
  const added = [...after.keys()].filter(id => !before.has(id));
  return {
    product: binding.product, site: binding.site, baseline: baseline.revision, candidate: candidate.revision,
    removed, reduced, reasoningChanges, added: added.length,
    listedCandidates: added.filter(id => review.candidates[binding.site].includes(id)),
    missingChecks,
    decision: candidate.revision === binding.comparison || missingChecks.length || removed || reduced || reasoningChanges ? "retain_baseline" : "manual_review",
  };
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    requireInput(process.argv.length === 3);
    const path = process.argv[2];
    const info = statSync(path);
    requireInput(info.isFile() && info.size <= 1024 * 1024);
    const report = compareBuddyIdentity(JSON.parse(readFileSync(path, "utf8")));
    console.log(JSON.stringify(report, null, 2));
    if (report.decision === "retain_baseline") process.exitCode = 1;
  } catch {
    // Never echo paths, original records or parse exceptions.
    console.error("Invalid Buddy comparison input. Supply a sanitized local JSON file.");
    process.exitCode = 2;
  }
}
