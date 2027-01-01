import { describe, expect, it } from "vitest";
import type { ShareMarketSale } from "@/lib/api/share";
import { familyById } from "@/server/providerRegistry";
import { createProviderBundleDraft, updateBundleModel } from "./bundleDraft";
import { bundleMarketImpacts, type SoldShare } from "./bundleMarketImpact";
import { updateSharedConnection } from "./customConnection";

function sale(affectedBuyers = 2, status: ShareMarketSale["token"]["status"] = "unlisted", app?: SoldShare["app"]): SoldShare {
  return { app, marketSale: {
    affectedBuyers, daily: { status: "paused", canList: false },
    token: { status, canList: false }, dailyUrl: "https://example.org/d", tokenUrl: "https://example.org/t",
  } };
}

function savedDraft(family = "family.custom_http") {
  const draft = createProviderBundleDraft(familyById(family)!);
  for (const s of draft.surfaces) s.enabled = s.app === "codex";
  return draft;
}

describe("bundleMarketImpacts", () => {
  it("omits an unfinished fixed model from buyer impact until a model is chosen", () => {
    const saved = savedDraft();
    const next = updateBundleModel(structuredClone(saved), "single", "   ");
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([]);
  });

  it("flags a global fixed model only on previously open interfaces", () => {
    const saved = savedDraft();
    const next = updateBundleModel(structuredClone(saved), "single", "  large  ");
    next.surfaces.find((s) => s.app === "claude")!.enabled = true;
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([{ kind: "fixed", app: "codex", after: "large" }]);
    expect(bundleMarketImpacts(saved, next, sale(0))).toEqual([]);
    expect(bundleMarketImpacts(saved, next, sale(0, "active"))).toEqual([]);
    expect(bundleMarketImpacts(saved, next, undefined)).toEqual([]);
  });

  it("compares effective fixed models across scopes and ignores restored or buyer-selected models", () => {
    const saved = updateBundleModel(savedDraft(), "single", "first");
    const next = structuredClone(saved);
    next.modelPolicyScope = "per_app";
    const codex = next.surfaces.find((s) => s.app === "codex")!;
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([]);
    codex.modelPolicy = "single";
    codex.upstreamModel = "second";
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([
      { kind: "fixed", app: "codex", before: "first", after: "second" },
    ]);
    codex.upstreamModel = " first ";
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([]);
  });

  it("compares normalized global filters including pending input and changes of mode", () => {
    const saved = savedDraft();
    saved.requestFilter = { mode: "allowlist", models: ["a", "b"] };
    const check = (mode: "allowlist" | "denylist", models: string[], input?: string) =>
      bundleMarketImpacts(saved, { ...saved, requestFilter: { mode, models, input } }, sale());
    const impact = [{ kind: "filter", app: "codex" }];
    expect(check("allowlist", ["a"])).toEqual(impact);
    expect(check("allowlist", ["b", "b"], " a ")).toEqual([]);
    expect(check("allowlist", ["a", "b", "c"])).toEqual([]);
    expect(check("denylist", ["c"])).toEqual([]);
    expect(check("denylist", ["c"], "b")).toEqual(impact);
    saved.requestFilter = { mode: "denylist", models: ["a", "b"] };
    expect(check("denylist", ["a"])).toEqual([]);
    expect(check("denylist", ["a", "c"])).toEqual(impact);
    expect(check("allowlist", ["c"])).toEqual(impact);
    expect(check("allowlist", [])).toEqual([]);
  });

  it("flags a filter added while switching from a fixed model to buyer choice", () => {
    const saved = updateBundleModel(savedDraft(), "single", "first");
    const next = updateBundleModel(structuredClone(saved), "passthrough", "");
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([]);
    next.requestFilter = { mode: "allowlist", models: ["first"] };
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([{ kind: "filter", app: "codex" }]);
  });

  it("checks models of the main App only, but every closed interface", () => {
    const saved = savedDraft();
    for (const s of saved.surfaces) s.enabled = s.app !== "gemini";
    const next = updateBundleModel(structuredClone(saved), "single", "large");
    expect(bundleMarketImpacts(saved, next, sale(1, "unlisted", "claude")))
      .toEqual([{ kind: "fixed", app: "claude", after: "large" }]);
    next.surfaces.find((s) => s.app === "claude")!.enabled = false;
    expect(bundleMarketImpacts(saved, next, sale(1, "unlisted", "codex")).map((i) => i.kind).sort())
      .toEqual(["disabled", "fixed"]);
  });

  it("checks independent filters and reports a closed interface only once", () => {
    const saved = savedDraft();
    saved.modelPolicyScope = "per_app";
    const next = structuredClone(saved);
    next.requestFilter = { mode: "denylist", models: ["ignored"] };
    for (const s of next.surfaces) s.requestFilter = { mode: "denylist", models: ["hidden"] };
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([{ kind: "filter", app: "codex" }]);
    next.surfaces.find((s) => s.app === "codex")!.enabled = false;
    next.surfaces.find((s) => s.app === "claude")!.enabled = true;
    expect(bundleMarketImpacts(saved, next, sale())).toEqual([{ kind: "disabled", app: "codex" }]);
    expect(bundleMarketImpacts(saved, next, sale(0, "active"))).toEqual([]);
  });

  it("flags a different account or family and ignores login refreshes", () => {
    const saved = savedDraft("family.openai_oauth");
    saved.accountId = "old";
    saved.accountGeneration = 1;
    expect(bundleMarketImpacts(saved, { ...saved, accountGeneration: 2 }, sale(1, "active"))).toEqual([]);
    expect(bundleMarketImpacts(saved, { ...saved, accountId: "new" }, sale(1, "active"))).toEqual([
      { kind: "upstream" }, { kind: "metered" },
    ]);
    expect(bundleMarketImpacts(saved, savedDraft(), sale())).toContainEqual({ kind: "upstream" });
  });

  it("compares the enabled upstream after resolving shared connection settings", () => {
    const saved = updateSharedConnection(savedDraft(), { endpoint: "https://one.example/v1" });
    const changed = updateSharedConnection(saved, { endpoint: "https://two.example/v1" });
    expect(bundleMarketImpacts(saved, changed, sale())).toEqual([{ kind: "upstream" }]);
    expect(bundleMarketImpacts(saved, changed, sale(0, "unavailable"))).toEqual([{ kind: "metered" }]);
    const restored = updateSharedConnection(changed, { endpoint: " https://one.example/ " });
    expect(bundleMarketImpacts(saved, restored, sale(2, "active"))).toEqual([]);
  });

  it("limits bundle and interface key changes to listed metered sales", () => {
    for (const saved of [savedDraft(), savedDraft("family.anthropic_api_key")]) {
      const next = structuredClone(saved);
      const key = next.shared ? next.surfaces.find((s) => s.enabled)!.secret : Object.values(next.secrets)[0];
      key.value = "replacement";
      expect(bundleMarketImpacts(saved, next, sale())).toEqual([]);
      expect(bundleMarketImpacts(saved, next, sale(2, "active"))).toEqual([{ kind: "metered" }]);
      key.value = " ";
      expect(bundleMarketImpacts(saved, next, sale(0, "active"))).toEqual([]);
      key.clear = true;
      expect(bundleMarketImpacts(saved, next, sale(0, "paused"))).toEqual([{ kind: "metered" }]);
    }
  });

  it("ignores names, notes, icons, timeouts, test models and disabled connections", () => {
    const saved = savedDraft();
    const next = structuredClone(saved);
    next.name = "Renamed";
    expect(bundleMarketImpacts(saved, next, sale(1, "active"))).toEqual([]);
    next.notes = "Notes";
    next.icon = "other";
    next.transport.timeoutSeconds = "20";
    next.testModel = next.surfaceTestModels.codex = "probe";
    const inactive = next.surfaces.find((s) => !s.enabled)!;
    inactive.endpoint = "https://other.example";
    inactive.secret.value = "unused";
    expect(bundleMarketImpacts(saved, next, sale(1, "active"))).toEqual([]);
  });
});
