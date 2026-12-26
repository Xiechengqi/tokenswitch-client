import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { compareBuddyIdentity, review } from "./buddy-identity-review.mjs";

function fixture({ product, site, baseline }) {
  const model = { id: "hy3", tools: true, images: true, context: 128000, maxOutput: 8192, efforts: ["low", "high"],
    defaultEffort: "high", wire: "reasoning_effort", canDisable: false, onlyReasoning: false };
  return {
    baseline: { product, site, revision: baseline, models: [model] },
    candidate: { product, site, revision: product + ":cli:2.176.0:v1", models: [{ ...model }] },
    checks: Object.fromEntries(review.checks.map(k => [k, true])),
  };
}
test("four independent Buddy bindings retain their reviewed identity", () => {
  assert.deepEqual(review.bindings.map(b => b.product + "/" + b.site).sort(),
    ["codebuddy/cn", "codebuddy/intl", "workbuddy/cn", "workbuddy/intl"]);
  const source = readFileSync(new URL("../../src/domain/codebuddy.rs", import.meta.url), "utf8");
  for (const b of review.bindings) {
    assert.equal(b.status, "live_pending");
    assert.ok(source.includes('"' + b.baseline + '"'));
    assert.ok(source.includes('"' + b.comparison + '"'));
    const input = fixture(b);
    const comparison = structuredClone(input);
    comparison.candidate.revision = b.comparison;
    assert.equal(compareBuddyIdentity(comparison).decision, "retain_baseline");
    input.candidate.models.push({ ...input.candidate.models[0], id: "deepseek-v4.1-flash" });
    const result = compareBuddyIdentity(input);
    assert.equal(result.decision, "manual_review");
    assert.deepEqual(result.listedCandidates, ["deepseek-v4.1-flash"]);
    for (const key of review.checks) {
      assert.equal(compareBuddyIdentity({ ...input, checks: { ...input.checks, [key]: false } }).decision, "retain_baseline");
    }
  }
});
test("Buddy comparisons detect offsetting removals, capability loss and wire changes", () => {
  const input = fixture(review.bindings[0]);
  input.baseline.models.push({ ...input.baseline.models[0], id: "other" });
  input.candidate.models.push({ ...input.candidate.models[0], id: "replacement" });
  Object.assign(input.candidate.models[0], { images: false, context: null, wire: "reasoning.effort" });
  const result = compareBuddyIdentity(input);
  assert.deepEqual([result.added, result.removed, result.reduced, result.reasoningChanges], [1, 1, 1, 1]);
  assert.equal(result.decision, "retain_baseline");
  assert.ok(!JSON.stringify(result).includes("replacement"));
});
test("Buddy comparison rejects invalid, duplicate, mixed-scope and private inputs", () => {
  for (const mutate of [
    x => { x.candidate.product = "workbuddy"; }, x => { x.candidate.site = "intl"; },
    x => { x.candidate.models.push(x.candidate.models[0]); }, x => { x.baseline.models = []; },
    x => { x.candidate.models[0].defaultEffort = "none"; }, x => { x.candidate.token = "private"; },
    x => { delete x.checks.billing; }, x => { x.checks.login = "yes"; },
  ]) {
    const input = fixture(review.bindings[0]);
    mutate(input);
    assert.throws(() => compareBuddyIdentity(input), /Invalid Buddy comparison input/);
  }
});

test("Buddy display profiles, pending IDs and reviewed text contracts stay distinct", () => {
  const source = readFileSync(new URL("../../src/domain/codebuddy.rs", import.meta.url), "utf8");
  for (const b of review.bindings) {
    assert.ok(source.includes('"' + b.comparison + '"'));
    assert.notEqual(b.comparison, b.baseline);
    assert.ok(b.comparison.startsWith(b.product + ":"));
    const contract = review.textContracts[b.site];
    assert.ok(contract);
    const all = [...contract.legacyCompatible, ...contract.explicitCli];
    assert.equal(all.length, new Set(all).size);
    assert.ok(all.every(id => /^[a-z0-9][a-z0-9._-]{0,127}$/.test(id)));
    assert.ok(contract.explicitCli.every(id => review.candidates[b.site].includes(id)));
    assert.ok(review.candidates[b.site].some(id => !all.includes(id)));
    const input = fixture(b);
    input.candidate.revision = b.comparison;
    const report = compareBuddyIdentity(input);
    assert.equal(report.decision, "retain_baseline");
  }
});
