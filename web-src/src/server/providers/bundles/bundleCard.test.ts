import { savedModelSummary, providerChangeWarnings } from "./modelPolicySummary";
import i18n from "@/i18n";
import {
  createProviderBundleDraft, duplicateProviderBundleDraft, editProviderBundleDraft, toProviderBundleWriteDraft,
} from "./bundleDraft";
import { familyById } from "@/server/providerRegistry";
import { describe, expect, it } from "vitest";

import type { ManagedAuthAccount } from "@/lib/api/auth";
import type {
  ProviderBundleView,
  ProviderResource,
  ProviderRuntimePlan,
} from "@/lib/api/providers";
import type { CoreProviderApp } from "@/server/providerRegistry";
import type { ProviderMeta } from "@/types";
import {
  accountPreflightIssue,
  bundleClientCoverage,
  draftClientCoverage,
  providerBundleDisplayTarget,
  providerBundlePrimaryResource,
  providerBundleTestResource,
} from "./bundleCard";

function runtime(
  app: CoreProviderApp,
  profileId: string,
  endpoint: string,
): ProviderRuntimePlan {
  return {
    providerKey: { app, providerId: "bundle-1" },
    providerRevision: 1,
    profileId,
    profileSchemaRevision: 1,
    driverId: "http.openai_chat",
    driverContractRevision: 1,
    endpoint,
    upstreamProtocol: "open_ai_chat",
    outboundIdentityPolicy: { kind: "server_identity" },
    authRef: { kind: "static_credential" },
    modelPolicy: { mode: "single", upstreamModel: "model" },
    transportPolicy: {
      timeoutMs: 300_000,
      streamFirstByteTimeoutMs: 300_000,
      streamIdleTimeoutMs: 300_000,
      redirectPolicy: "same_origin",
      directConnection: true,
    },
    extraHeaders: [],
    driverOptions: {},
    configurationState: "ready",
    warnings: [],
    runtimeFingerprint: "fixture",
  };
}

function resource(
  app: CoreProviderApp,
  profileId: string,
  settingsConfig: Record<string, unknown>,
  meta?: ProviderMeta,
  runtimeEndpoint?: string,
): ProviderResource {
  return {
    app,
    provider: {
      id: "bundle-1",
      name: "Provider",
      settingsConfig,
      meta,
    },
    providerType: meta?.providerType ?? "custom",
    providerTypeId: meta?.providerType ?? "custom",
    revision: 1,
    profileId,
    identity: { status: "bound" },
    credentialConfigured: true,
    credentialSlots: [],
    runtime: runtimeEndpoint
      ? runtime(app, profileId, runtimeEndpoint)
      : undefined,
  };
}

function bundle(
  familyId: string,
  surfaces: Partial<Record<CoreProviderApp, ProviderResource>>,
): ProviderBundleView {
  const supportedApps = Object.keys(surfaces) as CoreProviderApp[];
  return {
    id: "bundle-1",
    familyId,
    revision: 1,
    name: "Provider",
    modelPolicyScope: "global",
    testApp:
      familyId === "family.openai_oauth" && supportedApps.includes("codex")
        ? "codex"
        : (supportedApps[0] ?? "claude"),
    surfaceTestModels: {},
    transport: {},
    supportedApps,
    enabledApps: supportedApps,
    credentialConfigured: true,
    credentialSlots: [],
    surfaces,
  };
}

function account(): ManagedAuthAccount {
  return {
    id: "account-1",
    provider: "codex_oauth",
    authIdentityGeneration: 3,
    login: "openai-login",
    email: "owner@example.com",
    subscriptionLevel: "ChatGPT Plus",
    avatar_url: null,
    authenticated_at: 1,
    is_default: true,
    github_domain: "",
    subscriptionExpiry: {
      capability: "automatic",
      rule: null,
      ruleNextExpiresAt: null,
      automaticExpiresAt: null,
      legacyManualExpiresAt: null,
      manualExpiresAt: null,
      effectiveExpiresAt: null,
      source: null,
      kind: null,
    },
  };
}

describe("Provider Bundle card data", () => {
  it("shows Buddy display metadata only from the exact product binding", () => {
    for (const product of ["workbuddy_oauth", "codebuddy_oauth"] as const) {
      const view = bundle(`family.${product}`, Object.fromEntries(
        (["claude", "codex", "gemini"] as const).map((app) => [app, resource(app, `${app}.${product}`, {}, {
          providerType: product,
          authBinding: { source: "managed_account", authProvider: product, accountId: "account-1" },
        })]),
      ));
      const buddy = { ...account(), provider: product, email: null, login: "account-1", displayName: "138****0000" };
      expect(providerBundleDisplayTarget(view, [buddy]).value).toBe("138****0000");
      expect(providerBundleDisplayTarget(view, [{ ...buddy, provider: "codex_oauth" }]).value).toBe("account-1");
    }
  });

  it("uses the family credential Surface and shows its runtime API URL", () => {
    const view = bundle("family.nvidia", {
      claude: resource(
        "claude",
        "claude.nvidia",
        {},
        undefined,
        "https://claude.nvidia.example",
      ),
      codex: resource(
        "codex",
        "codex.nvidia",
        {},
        undefined,
        "https://integrate.api.nvidia.com/v1",
      ),
    });

    expect(providerBundlePrimaryResource(view)?.app).toBe("codex");
    expect(providerBundleDisplayTarget(view, [])).toEqual({
      kind: "api_url",
      value: "https://integrate.api.nvidia.com/v1",
    });
  });

  it("falls back to an enabled Surface when the credential Surface has no runtime", () => {
    const view = bundle("family.custom_http", {
      claude: resource("claude", "claude.custom_http", {}),
      codex: resource(
        "codex",
        "codex.custom_http",
        {},
        undefined,
        "https://codex.gateway.example/v1",
      ),
      gemini: resource("gemini", "gemini.custom_http", {}),
    });
    view.enabledApps = ["codex"];

    expect(providerBundleDisplayTarget(view, [])).toEqual({
      kind: "api_url",
      value: "https://codex.gateway.example/v1",
    });
  });

  it("selects only the configured test Surface", () => {
    const view = bundle("family.custom_http", {
      claude: resource("claude", "claude.custom_http", {}),
      codex: resource("codex", "codex.custom_http", {}),
      gemini: resource("gemini", "gemini.custom_http", {}),
    });
    view.testApp = "gemini";

    expect(providerBundleTestResource(view)?.app).toBe("gemini");
    view.enabledApps = ["claude", "codex"];
    expect(providerBundleTestResource(view)).toBeUndefined();
  });

  it("shows the bound OAuth subscription account instead of the Server route", () => {
    const authBinding = {
      source: "managed_account" as const,
      authProvider: "codex_oauth",
      accountId: "account-1",
      authIdentityGeneration: 3,
    };
    const view = bundle("family.openai_oauth", {
      claude: resource(
        "claude",
        "claude.openai_oauth",
        {},
        { providerType: "codex_oauth", authBinding },
      ),
      codex: resource(
        "codex",
        "codex.openai_oauth",
        {},
        { providerType: "codex_oauth", authBinding },
      ),
    });

    expect(accountPreflightIssue(view, [])).toBe("operationError.missingAccount");
    expect(accountPreflightIssue(view, [{ ...account(), authIdentityGeneration: 4 }])).toBe("operationError.stale");
    expect(accountPreflightIssue(view, [account()])).toBeUndefined();
    expect(providerBundleDisplayTarget(view, [account()])).toEqual({
      kind: "oauth_account",
      value: "owner@example.com",
      subscriptionLevel: "ChatGPT Plus",
    });
  });

  it("falls back to the bound account id while account metadata loads", () => {
    const view = bundle("family.openai_oauth", {
      codex: resource(
        "codex",
        "codex.openai_oauth",
        {},
        {
          providerType: "codex_oauth",
          authBinding: {
            source: "managed_account",
            authProvider: "codex_oauth",
            accountId: "account-1",
          },
        },
      ),
    });

    expect(providerBundleDisplayTarget(view, [])).toEqual({
      kind: "oauth_account",
      value: "account-1",
      subscriptionLevel: null,
    });
  });

  it("shows the verified Cursor API-key account instead of the public API URL", () => {
    const cursor = resource(
      "codex",
      "codex.cursor_api_key",
      {},
      { providerType: "cursor_apikey" },
      "https://api.cursor.com",
    );
    cursor.cursorAccount = {
      label: "cursor-owner@example.com",
      email: "cursor-owner@example.com",
      name: "Cursor Owner",
      credentialName: "SDK key",
      subscriptionLevel: "Cursor Pro+",
    };
    const view = bundle("family.cursor_api_key", { codex: cursor });

    expect(providerBundleDisplayTarget(view, [])).toEqual({
      kind: "api_key_account",
      value: "cursor-owner@example.com",
      subscriptionLevel: "Cursor Pro+",
    });
  });
});

it("summarizes saved Copilot and Kiro policies and preserves older fixed services on edit and copy", () => {
  for (const product of ["github_copilot", "kiro_oauth"] as const) {
    const copilot = product === "github_copilot";
    const familyId = "family." + product;
    const draft = createProviderBundleDraft(familyById(familyId)!);
    const write = toProviderBundleWriteDraft(draft);
    const view = bundle(familyId, {});
    view.modelPolicyScope = write.modelPolicyScope;
    view.testApp = write.testApp;
    for (const s of write.surfaces) {
      const row = resource(s.app, s.profileId, {}, { providerType: product }, "https://example.com");
      row.runtime!.modelPolicy = s.modelPolicy === "single"
        ? { mode: "single", upstreamModel: s.upstreamModel! } : { mode: "passthrough" };
      view.surfaces[s.app] = row;
      view.enabledApps.push(s.app);
    }
    const all = i18n.t("providerBundle.allPassthrough");
    expect(savedModelSummary(view, i18n.t)).toBe(copilot
      ? "Claude / Codex · " + all : "Claude · " + all + " · Codex → claude-sonnet-4-8");

    view.modelPolicyScope = copilot ? "per_app" : "global";
    for (const app of view.enabledApps) {
      view.surfaces[app]!.runtime!.modelPolicy = { mode: "single", upstreamModel: copilot ? "old-" + app : "old" };
    }
    for (const read of [editProviderBundleDraft, duplicateProviderBundleDraft]) {
      const saved = toProviderBundleWriteDraft(read(view));
      expect(saved.modelPolicyScope).toBe(view.modelPolicyScope);
      expect(saved.surfaceTestModels).toEqual({});
      expect(saved.modelPolicy).toBe(copilot ? undefined : "single");
      expect(saved.upstreamModel).toBe(copilot ? undefined : "old");
      for (const s of saved.surfaces) {
        expect(s.modelPolicy).toBe(copilot ? "single" : undefined);
        expect(s.upstreamModel).toBe(copilot ? "old-" + s.app : undefined);
      }
    }
  }
});

it("combines identical fixed models without hiding different mappings", () => {
  const view = bundle("family.devin_oauth", {
    claude: resource("claude", "claude.devin_oauth", {}, undefined, "https://example.com"),
    codex: resource("codex", "codex.devin_oauth", {}, undefined, "https://example.com"),
  });
  expect(savedModelSummary(view, i18n.t)).toBe("Claude / Codex → model");
  view.surfaces.codex!.runtime!.modelPolicy = { mode: "single", upstreamModel: "other" };
  expect(savedModelSummary(view, i18n.t)).toBe("Claude → model · Codex → other");
});

describe("bundleClientCoverage", () => {
  const devinMeta = { providerType: "devin_oauth" } as ProviderMeta;

  it("lists only the clients reviewed for the Apps the bundle enables", () => {
    const both = bundle("family.devin_oauth", {
      claude: resource("claude", "claude.devin_oauth", {}, devinMeta),
      codex: resource("codex", "codex.devin_oauth", {}, devinMeta),
    });
    const records = bundleClientCoverage(both).flatMap((item) => item.reviews);
    expect(records.map((entry) => entry.client)).toEqual(expect.arrayContaining(["claude-code", "codex", "workbuddy"]));
    both.enabledApps = ["codex"];
    const active = bundleClientCoverage(both);
    expect(active.map((row) => row.app)).toEqual(["codex"]);
    expect(active[0].reviews.some((r) => r.client === "claude-code")).toBe(false);
    both.enabledApps = [];
    expect(bundleClientCoverage(both)).toEqual([]);
  });

  it("follows the active draft and global and independent policies", () => {
    const draft = createProviderBundleDraft(familyById("family.devin_oauth")!);
    draft.modelPolicyScope = "global";
    draft.modelPolicy = "passthrough";
    draft.requestFilter = { mode: "allowlist", models: ["x"] };
    expect(draftClientCoverage(draft).map((item) => item.restriction)).toEqual(["allowlist", "allowlist"]);
    draft.surfaces[0].enabled = false;
    draft.surfaces[1].modelPolicy = "single";
    draft.modelPolicyScope = "per_app";
    const result = draftClientCoverage(draft);
    expect(result).toHaveLength(1);
    expect(result[0]).toMatchObject({ app: "codex", restriction: "fixed" });
  });

  it("lists no reviewed clients for an unknown family", () => {
    const custom = bundle("family.custom", { claude: resource("claude", "custom", {}) });
    expect(bundleClientCoverage(custom)[0].reviews).toEqual([]);
  });
});

it("summarizes old filters on cards and when changing the number of models", () => {
  const t = i18n.getFixedT("zh");
  const view = bundle("family.devin_oauth", {
    claude: resource("claude", "claude.devin_oauth", {}, undefined, "https://example.com"),
    codex: resource("codex", "codex.devin_oauth", {}, undefined, "https://example.com"),
  });
  view.modelPolicyScope = "global";
  for (const s of Object.values(view.surfaces)) {
    s!.runtime!.modelPolicy = { mode: "passthrough", requestFilter: { mode: "allowlist", models: [] } };
  }
  const all = editProviderBundleDraft(view);
  expect(all.requestFilter).toBeUndefined();
  expect(savedModelSummary(view, t)).toBe("Claude / Codex · 不限模型");
  for (const mode of ["allowlist", "denylist"] as const) {
    const requestFilter = { mode, models: ["a", "b"] };
    for (const s of Object.values(view.surfaces))
      s!.runtime!.modelPolicy = { mode: "passthrough", requestFilter };
    const label = mode === "allowlist" ? "只允许" : "不允许";
    expect(savedModelSummary(view, t)).toBe("Claude / Codex · " + label + " 2 个模型");
    const saved = editProviderBundleDraft(view);
    expect(providerChangeWarnings(all, saved, t)).toContain("Claude：不限模型 → " + label + " 2 个模型");
    const next = { ...saved, requestFilter: { mode, models: ["a"] } };
    expect(providerChangeWarnings(saved, next, t)).toContain("Claude：" + label + " 2 个模型 → " + label + " 1 个模型");
    expect(toProviderBundleWriteDraft(duplicateProviderBundleDraft(view)).requestFilter).toEqual(requestFilter);
  }
});

it.each(["zh", "zh-TW", "en", "ja"])("uses plain model choices and feedback in %s", (language) => {
  for (const key of [
    "serverProviderForm.model.title", "providerBundle.allPassthrough", "providerBundle.modelAllHint",
    "providerBundle.filter_allowlist", "providerBundle.filter_denylist", "providerBundle.modelSingle",
    "providerBundle.summary_allowlist", "providerBundle.summary_denylist", "providerBundle.modelSummarySingle",
    "providerBundle.validation.requestFilterEmpty", "providerEdit.clearModels", "savedModels.updated",
    "codexOauth.chatThrough", "codexOauth.bridgeSettings", "codexOauth.serviceTierPassthrough",
  ]) {
    const label = i18n.getResource(language, "translation", key);
    expect(label, key).toBeTruthy();
    expect(label).not.toMatch(/透[传傳過]|[黑白]名[单單]|策略|上游模型|pass[ -]?through|allowlist|denylist|policy|ポリシー|パススルー/i);
  }
});
