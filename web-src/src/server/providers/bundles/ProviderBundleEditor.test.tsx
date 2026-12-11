import { beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { ShareRecord, ShareUserGrantMap } from "@/lib/api/share";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ProviderBundleView, ProviderBundleWriteDraft } from "@/lib/api/providers";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { familyById } from "@/server/providerRegistry";
import i18n from "@/i18n";
import { HttpResponseError } from "@/lib/runtime";
import { OWNER_SCOPE, WorkspaceScope, type WorkspaceScopeValue } from "@/lib/workspaceScope";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { ProviderBundleEditor } from "./ProviderBundleEditor";
import { ProviderBundlesPage } from "./ProviderBundlesPage";

const mocks = vi.hoisted(() => ({
  upsertBundle: vi.fn(), getBundle: vi.fn(), shareSave: vi.fn(), toastError: vi.fn(), onSaved: vi.fn(),
  toastSuccess: vi.fn(), toastWarning: vi.fn(),
  validateBundleDraft: vi.fn(), previewGrant: vi.fn(), preflight: vi.fn(),
  shares: [] as ShareRecord[],
  fetchBuddyAccountModels: vi.fn(), fetchDevinAccountModels: vi.fn(), fetchSavedModels: vi.fn(),
  getBundles: vi.fn(), getBundleDeletePreview: vi.fn(),
  accounts: [] as ManagedAuthAccount[],
}));
vi.mock("sonner", () => ({ toast: { error: mocks.toastError, success: mocks.toastSuccess, warning: mocks.toastWarning } }));
vi.mock("@/lib/api/providers", () => ({ providersApi: {
  upsertBundle: mocks.upsertBundle,
  getBundle: mocks.getBundle,
  getBundles: mocks.getBundles,
  getBundleDeletePreview: mocks.getBundleDeletePreview,
  validateBundleDraft: mocks.validateBundleDraft,
  fetchBuddyAccountModels: mocks.fetchBuddyAccountModels,
  fetchDevinAccountModels: mocks.fetchDevinAccountModels,
  fetchSavedModels: mocks.fetchSavedModels,
  getRequestDefaults: async () => ({ requestTimeoutSeconds: 300, streamFirstByteTimeoutSeconds: 120, streamIdleTimeoutSeconds: 300 }),
  getHealthCheckConfig: async () => ({ timeoutSeconds: 30, maxRetries: 0, degradedThresholdSeconds: 10, testModels: { claude: "test", codex: "test", gemini: "test" } }),
} }));
vi.mock("@/lib/api/share", async (original) => ({
  ...await original<typeof import("@/lib/api/share")>(),
  shareApi: { saveProviderBundleShare: mocks.shareSave, preflightProviderBundleShare: mocks.preflight, previewGrantCapabilities: mocks.previewGrant },
}));
vi.mock("@/lib/query", async (original) => ({
  ...await original<typeof import("@/lib/query")>(),
  useManagedAccountsQuery: () => ({ data: mocks.accounts }),
  useSharesQuery: () => ({ data: mocks.shares }),
  useClientTunnelQuery: () => ({ data: { config: { ownerEmail: "owner@example.com" } } }),
}));
vi.mock("@/components/providers/ShareUserGrantsEditor", () => ({
  ShareUserGrantsEditor: ({ grantCapabilities, value, onChange }: {
    grantCapabilities?: boolean; value: ShareUserGrantMap; onChange: (grants: ShareUserGrantMap) => void;
  }) => grantCapabilities ? <button type="button" onClick={() => {
    const alice = value["alice@example.com"];
    onChange({ ...value, "alice@example.com": { ...alice, policy: { ...alice.policy, allowedOperations: ["tool.web_search"] } } });
  }}>Allow search for Alice</button> : null,
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

function fixture(): ProviderBundleView {
  const family = familyById("family.custom_http")!;
  return {
    id: "custom-editor", familyId: family.familyId, name: "Custom", revision: 1,
    modelPolicyScope: "global", testApp: "codex", surfaceTestModels: {}, transport: {},
    supportedApps: ["claude", "codex", "gemini"], enabledApps: ["codex"], credentialConfigured: true, credentialSlots: [],
    surfaces: Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
      app, profileId, revision: 1, providerType: "custom", providerTypeId: "custom",
      provider: { id: "custom-editor", name: "Custom", settingsConfig: {
        env: app === "codex" ? { OPENAI_BASE_URL: "https://example.invalid/v1" } : {},
        modelMapping: { mode: "passthrough" },
      } },
      customBinding: {
        upstreamProtocol: app === "codex" ? "open_ai_responses" : app === "claude" ? "anthropic_messages" : "gemini_native",
        authScheme: app === "gemini" ? "api_key" : "bearer",
      },
      identity: { status: "bound" }, credentialConfigured: app === "codex",
      credentialSlots: app === "codex" ? ["/settingsConfig/apiKey"] : [],
    }])),
  };
}

function requestFilterTabs(container: Element) {
  return Array.from(container.querySelectorAll<HTMLElement>('[role="tablist"]'))
    .filter((tabs) => tabs.getAttribute("aria-label") === i18n.t("providerBundle.requestFilter"));
}

function selectTab(tab: Element) {
  return act(async () => { tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })); });
}

async function openPanel(container: Element, selector: string) {
  const trigger = container.querySelector<HTMLButtonElement>(selector);
  expect(trigger, selector).not.toBeNull();
  if (trigger!.getAttribute("aria-expanded") !== "true")
    await act(async () => trigger!.click());
}

function saveButton(): HTMLButtonElement {
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button"))
    .find(button => button.textContent === i18n.t("common.save"));
  if (!button) throw new Error("save button missing");
  return button;
}

beforeEach(() => {
  localStorage.clear();
  vi.resetAllMocks();
  mocks.accounts = [];
  mocks.shares = [];
  mocks.preflight.mockResolvedValue({canShare:true});
  mocks.validateBundleDraft.mockResolvedValue({ requiresRebind: false });
  mocks.fetchSavedModels.mockResolvedValue({ models: [] });
  mocks.fetchBuddyAccountModels.mockImplementation(async (identity) => ({
    ...identity, models: [{ id: "hy3", upstreamModel: "hy3" }], source: "fixture", stale: false, fetchedAtMs: 1,
  }));
});

describe("Provider editor disclosures", () => {
  function editorFixture() {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const cancel = vi.fn();
    let visit = 0;
    const render = async (bundle: ProviderBundleView, scope: WorkspaceScopeValue = OWNER_SCOPE,
      options: { initialSection?: "model"; duplicate?: boolean } = {}) => {
      await act(async () => root.render(<QueryClientProvider client={client}><WorkspaceScope.Provider value={scope}>
        <ProviderBundleEditor key={++visit} bundle={bundle} {...options} onSaved={mocks.onSaved} onCancel={cancel} />
      </WorkspaceScope.Provider></QueryClientProvider>));
    };
    const expanded = (id: string) => container.querySelector("#" + id)?.getAttribute("aria-expanded");
    const close = async () => { await act(async () => root.unmount()); client.clear(); container.remove(); };
    return { container, render, expanded, cancel, close };
  }

  it("restores manual nested choices across visits, isolating providers, leases and duplicate drafts", async () => {
    const view = editorFixture();
    const { container, expanded } = view;
    const bundle = fixture();
    const advanced = () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("providerBundle.authAdvanced"))!;
    const more = () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("providerBundle.moreOptions"))!;
    try {
      await view.render(bundle);
      const cards = Array.from(container.querySelectorAll('[id^="bundle-card-"]'));
      expect(cards.length).toBeGreaterThanOrEqual(4);
      expect(cards.every(c => c.getAttribute("aria-expanded") === "false")).toBe(true);
      await openPanel(container, "#bundle-card-surfaces");
      expect(expanded("bundle-shared-policy")).toBe("false");
      expect(expanded("bundle-app-codex")).toBe("false");
      await openPanel(container, "#bundle-app-codex");
      expect(advanced().getAttribute("aria-expanded")).toBe("false");
      await act(async () => advanced().click());
      expect(more().getAttribute("aria-expanded")).toBe("false");
      await act(async () => more().click());
      const card = container.querySelector<HTMLButtonElement>("#bundle-card-surfaces")!;
      await act(async () => card.click());
      expect(container.querySelector("#surface-codex-user-agent")).toBeNull();
      await act(async () => card.click());
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      await openPanel(container, "#bundle-app-claude");
      expect(advanced().getAttribute("aria-expanded")).toBe("false");
      await openPanel(container, "#bundle-app-codex");
      expect(saveButton().disabled).toBe(true);
      await act(async () => container.querySelector<HTMLButtonElement>('button[title="' + i18n.t("common.back") + '"]')!.click());
      expect(view.cancel).toHaveBeenCalledOnce();

      await view.render({ ...bundle, name: "Renamed", revision: 2 });
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      const tenant = { role: "tenant", leaseId: "first", commands: new Set<string>() } as const;
      await view.render(bundle, tenant);
      expect(expanded("bundle-card-surfaces")).toBe("false");
      await openPanel(container, "#bundle-card-diagnostics");
      await view.render(bundle, { ...tenant, leaseId: "second" });
      expect(expanded("bundle-card-diagnostics")).toBe("false");
      await view.render({ ...bundle, id: "other-provider" });
      expect(expanded("bundle-card-surfaces")).toBe("false");
      await view.render(bundle, OWNER_SCOPE, { duplicate: true });
      await act(async () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("common.next"))!.click());
      expect(expanded("bundle-card-surfaces")).toBe("false");
      await view.render(bundle);
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      expect(expanded("bundle-card-diagnostics")).toBe("false");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("reveals a model link and a nested probe error without replacing the normal view", async () => {
    const view = editorFixture();
    const { container, expanded } = view;
    const bundle = { ...fixture(), surfaceTestModels: { codex: "x".repeat(257) } };
    const saved = () => Object.entries(localStorage).filter(([key]) => key.startsWith("provider-disclosures:"));
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      expect(expanded("bundle-shared-policy")).toBe("true");
      expect(saved()).toHaveLength(0);
      await openPanel(container, "#bundle-card-connection");
      const manual = saved();
      await view.render(bundle);
      expect(expanded("bundle-card-surfaces")).toBe("false");
      await act(async () => {
        const input = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Edited");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      await vi.waitFor(() => expect(document.activeElement?.id).toBe("provider-bundle-codex-test-model"));
      expect(saved()).toEqual(manual);
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      await view.render(bundle);
      expect(expanded("bundle-card-connection")).toBe("true");
      expect(expanded("bundle-card-diagnostics")).toBe("false");
    } finally { await view.close(); }
  });

  it("recovers from invalid stored data and remembers manual changes in memory if storage refuses writes", async () => {
    const view = editorFixture();
    const bundle = { ...fixture(), id: "unwritable-storage" };
    const key = 'provider-disclosures:v1:["owner","unwritable-storage"]';
    localStorage.setItem(key, "{");
    const write = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("Quota exceeded"); });
    try {
      await view.render(bundle);
      expect(view.expanded("bundle-card-surfaces")).toBe("false");
      await openPanel(view.container, "#bundle-card-surfaces");
      await view.render(bundle);
      expect(view.expanded("bundle-card-surfaces")).toBe("true");
      expect(saveButton().disabled).toBe(true);
    } finally { write.mockRestore(); await view.close(); }
  });
});

describe("Provider Bundle editor save stages", () => {
  it("opens a single Gemini interface from a model link, and collapses it on a normal first visit", async () => {
    const family = familyById("family.gemini_api_key")!;
    const bundle = fixture();
    const gemini = bundle.surfaces.gemini!;
    bundle.familyId = family.familyId;
    bundle.enabledApps = bundle.supportedApps = ["gemini"];
    bundle.surfaces = { gemini: { ...gemini, profileId: family.surfaces[0].profileId } };
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={bundle} initialSection="model" onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      expect(container.querySelector("#surface-gemini-enabled")?.getAttribute("aria-checked")).toBe("true");
      expect(container.querySelector("#bundle-field-modelScope")).toBeNull();
      expect(container.textContent).toContain(i18n.t("providerBundle.modelProfileFixed"));
      expect(requestFilterTabs(container)).toHaveLength(1);
      expect(container.querySelector("#bundle-field-modelPolicy")).not.toBeNull();
      expect(container.querySelector("#bundle-field-upstreamModel")).toBeNull();
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor key="normal-visit" bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await openPanel(container, "#bundle-card-surfaces");
      expect(container.querySelector("#bundle-app-gemini")?.getAttribute("aria-expanded")).toBe("false");
      expect(container.querySelector("#surface-gemini-enabled")?.getAttribute("aria-checked")).toBe("true");
      expect(requestFilterTabs(container)).toHaveLength(0);
      await openPanel(container, "#bundle-app-gemini");
      expect(requestFilterTabs(container)).toHaveLength(1);
      expect(saveButton().disabled).toBe(true);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("keeps independent filters on cancel and applies the explicitly selected App when merging", async () => {
    const bundle = fixture();
    bundle.modelPolicyScope = "per_app";
    for (const surface of Object.values(bundle.surfaces)) {
      if (!surface) continue;
      surface.provider.settingsConfig.modelMapping = {
        mode: "passthrough",
        requestFilter: { mode: surface.app === "codex" ? "denylist" : "allowlist", models: [`${surface.app}-only`] },
      };
    }
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2, modelPolicyScope: "global" });
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const findButton = (parent: Element, key: string) => Array.from(parent.querySelectorAll("button"))
      .find((button) => button.textContent === i18n.t(key))!;
    const openMerge = async () => {
      const tab = findButton(container, "providerBundle.modelScopeGlobal");
      await act(async () => tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })));
      return Array.from(container.querySelectorAll("fieldset")).find((field) =>
        field.querySelector(":scope > legend")?.textContent === i18n.t("providerBundle.modelScopeMergeTitle"))!;
    };
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-app-claude");
      const dialog = await openMerge();
      expect(findButton(dialog, "providerBundle.modelScopeMergeConfirm").disabled).toBe(true);
      await act(async () => findButton(dialog, "common.cancel").click());
      expect(requestFilterTabs(container)).toHaveLength(1);
      const row = Array.from(container.querySelectorAll<HTMLButtonElement>("button[aria-expanded]"))
        .find((button) => button.textContent?.includes("Codex API"))!;
      await act(async () => row.click());
      expect(container.querySelector("#surface-codex-enabled")?.getAttribute("aria-checked")).toBe("true");
      expect(requestFilterTabs(container)[0].querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("providerBundle.filter_denylist"));
      const reopened = await openMerge();
      const codex = Array.from(reopened.querySelectorAll("label"))
        .find((label) => label.textContent?.includes("codex-only"))!;
      await act(async () => codex.querySelector("input")!.click());
      expect(reopened.querySelector("[aria-live]")?.textContent).toContain("claude-only");
      await act(async () => findButton(reopened, "providerBundle.modelScopeMergeConfirm").click());
      const filters = requestFilterTabs(container);
      expect(filters).toHaveLength(1);
      expect(filters[0].querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("providerBundle.filter_denylist"));
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledWith(expect.objectContaining({
        modelPolicyScope: "global", requestFilter: { mode: "denylist", models: ["codex-only"] },
      }));
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("opens the linked Bundle and saves the selected passthrough filter with the typed model ID", async () => {
    const bundle = fixture();
    for (const resource of Object.values(bundle.surfaces)) {
      if (resource) resource.provider.settingsConfig.modelMapping = {
        mode: "passthrough", requestFilter: { mode: "denylist", models: ["Alpha"] },
      };
    }
    const codex = bundle.surfaces.codex!;
    codex.credentialSlots.push("/settingsConfig/extraHeaders/X-Project");
    codex.runtime = {
      providerKey: { app: "codex", providerId: bundle.id }, providerRevision: codex.revision,
      profileId: codex.profileId!, profileSchemaRevision: 1,
      driverId: "http.openai_responses", driverContractRevision: 1,
      endpoint: "https://example.invalid/v1", upstreamProtocol: "open_ai_responses",
      outboundIdentityPolicy: {}, authRef: {}, driverOptions: {}, configurationState: "ready",
      modelPolicy: { mode: "passthrough", requestFilter: { mode: "denylist", models: ["Alpha"] } },
      probePolicyFingerprint: "probe", runtimeFingerprint: "saved-codex",
      transportPolicy: { timeoutMs: 5_000, redirectPolicy: "same_origin", directConnection: true },
    };
    mocks.fetchSavedModels.mockResolvedValue({ models: [{ id: "menu-id", upstreamModel: "wire-alias" }] });
    mocks.getBundles.mockResolvedValue([bundle]);
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const previousUrl = window.location.href;
    try {
      window.history.replaceState(null, "", "?view=providers&editBundle=custom-editor");
      await act(async () => root.render(
        <QueryClientProvider client={client}><ProviderBundlesPage /></QueryClientProvider>,
      ));
      const mode = await vi.waitFor(() => {
        const tabs = requestFilterTabs(container)[0];
        expect(tabs?.querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("providerBundle.filter_denylist"));
        return tabs;
      });
      expect(window.location.search).toBe("?view=providers");
      await vi.waitFor(() => expect(container.querySelector('datalist option[value="menu-id"]')).not.toBeNull());
      expect(container.querySelector('datalist option[value="wire-alias"]')).toBeNull();
      expect(mocks.fetchSavedModels).toHaveBeenCalledWith({
        app: "codex", providerId: bundle.id, providerRevision: codex.revision, runtimeFingerprint: "saved-codex",
      }, expect.anything());
      await selectTab(Array.from(mode.querySelectorAll('[role="tab"]'))
        .find((tab) => tab.textContent === i18n.t("providerBundle.filter_allowlist"))!);
      await act(async () => {
        const input = Array.from(container.querySelectorAll<HTMLInputElement>("input[list]"))
          .find((item) => item.getAttribute("aria-label") === i18n.t("providerBundle.requestModelId"))!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, " model-B ");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledWith(expect.objectContaining({
        id: bundle.id, modelPolicyScope: "global", modelPolicy: "passthrough", requestFilterVersion: 1,
        requestFilter: { mode: "allowlist", models: ["Alpha", "model-B"] },
      }));
    } finally {
      await act(async () => root.unmount());
      client.clear();
      window.history.replaceState(null, "", previousUrl);
      container.remove();
    }
  });

  it.each(["family.cursor_oauth", "family.cursor_api_key"])(
    "opens a read-only %s migration preview and starts a separately bound Grok draft",
    async (familyId) => {
      const family = familyById(familyId)!;
      const bundle = { ...fixture(), familyId, name: "Old Cursor" };
      bundle.surfaces = Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
        ...bundle.surfaces[app]!, profileId,
        provider: {
          id: bundle.id, name: bundle.name,
          settingsConfig: { modelMapping: { mode: "single", upstreamModel: app === "codex" ? "cursor-composer-fast" : "cursor-ask" } },
          meta: { authBinding: { accountId: "old-cursor-account" } },
        },
      }]));
      mocks.getBundles.mockResolvedValue([bundle]);
      mocks.getBundleDeletePreview.mockResolvedValue({ shareIds: ["share-one", "share-two"] });
      const container = document.createElement("div");
      document.body.appendChild(container);
      const root = createRoot(container);
      const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      const button = (key: string) => Array.from(container.querySelectorAll("button"))
        .find((item) => item.textContent === i18n.t(key));
      try {
        await act(async () => root.render(<QueryClientProvider client={client}><ProviderBundlesPage /></QueryClientProvider>));
        await vi.waitFor(() => expect(button("cursorRetirement.preview")).toBeDefined());
        await act(async () => button("cursorRetirement.preview")!.click());
        await vi.waitFor(() => expect(container.textContent).toContain("share-one, share-two"));
        expect(container.textContent).toContain("cursor-composer-fast");
        expect(container.textContent).toContain("cursor-ask");
        expect(container.textContent).toContain(i18n.t("cursorRetirement.fast"));
        expect(container.querySelector("input")).toBeNull();
        expect(mocks.getBundleDeletePreview).toHaveBeenCalledWith(bundle.id);
        await act(async () => button("cursorRetirement.create")!.click());
        await act(async () => button("common.next")!.click());
        expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value)
          .toBe(familyById("family.grok_oauth")!.label);
        expect(container.textContent).not.toContain("old-cursor-account");
        expect(mocks.upsertBundle).not.toHaveBeenCalled();
        expect(mocks.shareSave).not.toHaveBeenCalled();
      } finally {
        await act(async () => root.unmount());
        client.clear();
        container.remove();
      }
    },
  );

  it("saves and reopens the Grok switches on legacy Shares and locates permissions by user on v14", async () => {
    const family = familyById("family.grok_oauth")!;
    const bundle = fixture();
    bundle.familyId = family.familyId;
    bundle.surfaces = Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
      ...bundle.surfaces[app]!, profileId, providerType: "grok_oauth", providerTypeId: "grok_oauth",
      provider: { id: bundle.id, name: "Grok", settingsConfig: { modelMapping: { mode: "single", upstreamModel: "grok-4.6" } },
        meta: { authBinding: { source: "managed_account", authProvider: "grok_oauth", accountId: "grok-account", authIdentityGeneration: 1 } } },
    }]));
    const before = { imageGenerationEnabled: true, imageEditEnabled: false, videoGenerationEnabled: false };
    const legacy = normalizeShareRecord({ id: "grok-share", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com",
      status: "active", shareSlug: "grok-share", expiresAt: "2099-01-01T00:00:00Z", configRevision: 1, grokMediaPolicy: before })!;
    const after = { ...before, videoGenerationEnabled: true };
    const saved = { ...legacy, configRevision: 2, grokMediaPolicy: after };
    mocks.shareSave.mockResolvedValue(saved);
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    async function open(share: ShareRecord) {
      mocks.shares = [share];
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor key={share.configRevision} bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
    }
    const toggle = (key: keyof typeof before) => container.querySelector<HTMLButtonElement>(`#bundle-share-${key}`);
    try {
      await open(legacy);
      expect(toggle("imageGenerationEnabled")?.getAttribute("aria-checked")).toBe("true");
      expect(toggle("imageEditEnabled")?.getAttribute("aria-checked")).toBe("false");
      expect(toggle("videoGenerationEnabled")?.getAttribute("aria-checked")).toBe("false");
      await act(async () => toggle("videoGenerationEnabled")!.click());
      await act(async () => saveButton().click());
      expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({ shareId: legacy.id, grokMediaPolicy: after }));
      expect(mocks.onSaved).toHaveBeenCalledTimes(1);
      await open(saved);
      expect(toggle("videoGenerationEnabled")?.getAttribute("aria-checked")).toBe("true");
      await open({ ...saved, configRevision: 3, grantCapabilityPolicy: true });
      expect(toggle("videoGenerationEnabled")).toBeNull();
      expect(container.textContent).toContain(i18n.t("share.grantMedia.byUserHint"));
    } finally {
      await act(async () => root.unmount());
      client.clear(); container.remove();
    }
  });

  it("starts Custom creation with neutral identity and no connection preset", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      const familyLogo = Array.from(container.querySelectorAll("[title]"))
        .find((element) => element.getAttribute("title") === i18n.t("providerBundle.familyCustom"));
      expect(familyLogo?.querySelectorAll("svg circle").length).toBe(3);
      const next = Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("common.next"))!;
      await act(async () => next.click());
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Custom Provider");
      expect(container.querySelector('[title="Custom Provider"]')?.querySelectorAll("svg circle").length).toBe(3);
      expect(container.querySelector("#provider-bundle-quick-preset")).toBeNull();
      expect(container.querySelector("#provider-bundle-quick-preset-hint")).toBeNull();
      expect(container.textContent).not.toContain("Anthropic Bearer Relay");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("edits a legacy Anthropic Bearer relay without a preset or implicit configuration changes", async () => {
    const bundle = fixture();
    bundle.name = "Anthropic Bearer Relay";
    bundle.websiteUrl = "https://relay.example";
    bundle.icon = "anthropic";
    bundle.iconColor = "#D4915D";
    bundle.enabledApps = ["claude"];
    bundle.testApp = "claude";
    for (const resource of Object.values(bundle.surfaces)) {
      if (!resource) continue;
      const enabled = resource.app === "claude";
      resource.providerType = enabled ? "claude_auth" : "custom";
      resource.providerTypeId = resource.providerType;
      resource.provider.name = bundle.name;
      resource.provider.settingsConfig = {
        env: enabled ? { ANTHROPIC_BASE_URL: "https://relay.example/v1" } : {},
        modelMapping: { mode: "passthrough" },
      };
      resource.credentialConfigured = enabled;
      resource.credentialSlots = enabled ? ["/settingsConfig/apiKey"] : [];
    }
    const saved = { ...bundle, notes: "Reviewed relay", revision: 2 };
    mocks.upsertBundle.mockResolvedValue(saved);
    mocks.shareSave.mockResolvedValue(undefined);
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      expect(container.querySelector("#provider-bundle-quick-preset")).toBeNull();
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe(bundle.name);
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-app-claude");
      const advanced = Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("providerBundle.authAdvanced"))!;
      await act(async () => advanced.click());
      expect(container.textContent).toContain("Authorization: Bearer");
      expect(container.querySelector("#provider-bundle-quick-preset")).toBeNull();
      await act(async () => {
        const notes = container.querySelector<HTMLTextAreaElement>("textarea")!;
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(notes, saved.notes);
        notes.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
      expect(mocks.upsertBundle).toHaveBeenCalledWith(expect.objectContaining({
        name: bundle.name,
        websiteUrl: bundle.websiteUrl,
        icon: bundle.icon,
        iconColor: bundle.iconColor,
        notes: saved.notes,
        modelPolicyScope: "global",
        modelPolicy: "passthrough",
        testApp: "claude",
      }));
      const write = mocks.upsertBundle.mock.calls[0]![0] as ProviderBundleWriteDraft;
      expect(write.surfaces.map(({ app, enabled }) => ({ app, enabled })))
        .toEqual([
          { app: "claude", enabled: true },
          { app: "codex", enabled: false },
          { app: "gemini", enabled: false },
        ]);
      expect(write.surfaces[0]).toMatchObject({
        endpoint: "https://relay.example/v1",
        customBinding: { upstreamProtocol: "anthropic_messages", authScheme: "bearer" },
        credentialPatches: { "/settingsConfig/apiKey": { action: "keep" } },
      });
      expect(mocks.onSaved).toHaveBeenCalledWith(saved);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("shows Buddy account labels and follows the upstream probe model instead of global defaults", async () => {
    for (const product of ["workbuddy_oauth", "codebuddy_oauth"] as const) {
      const family = familyById(`family.${product}`)!;
      const view = fixture();
      view.familyId = family.familyId;
      view.enabledApps = ["claude", "codex", "gemini"];
      view.surfaces = Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
        ...view.surfaces[app]!, profileId, providerType: product, providerTypeId: product,
        provider: { id: view.id, name: "Buddy", settingsConfig: { modelMapping: { mode: "single", upstreamModel: "auto" } },
          meta: { providerType: product, authBinding: { source: "managed_account", authProvider: product, accountId: "buddy-local-id", authIdentityGeneration: 1 } } },
      }]));
      mocks.accounts = [{ id: "buddy-local-id", provider: product, authIdentityGeneration: 1,
        login: "buddy-local-id", email: null, displayName: "旧账号昵称", avatar_url: null,
        authenticated_at: 1, is_default: true, github_domain: "",
        subscriptionExpiry: { capability: "automatic", rule:null, ruleNextExpiresAt:null, automaticExpiresAt:null,
          legacyManualExpiresAt:null, manualExpiresAt:null, effectiveExpiresAt:null, source:null, kind:null },
      }];
      const container = document.createElement("div");
      document.body.appendChild(container);
      const root = createRoot(container);
      const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
      client.setQueryData(["managed-auth-status", product], { accounts: mocks.accounts, authenticated:true, default_account_id:"buddy-local-id" });
      client.setQueryData(["account-capabilities"], [{ providerType: product,
        inferenceBindingSupported:true, credentialOwnership:"managed_account", deprecatedForInference:false,
        supportsStartLogin:true, supportsImport:true,
      }]);
      try {
        await act(async () => root.render(<QueryClientProvider client={client}>
          <ProviderBundleEditor bundle={view} onSaved={mocks.onSaved} onCancel={() => {}} />
        </QueryClientProvider>));
        await openPanel(container, "#bundle-card-connection");
        expect(container.textContent).toContain("旧账号昵称");
        await openPanel(container, "#bundle-card-diagnostics");
        const model = container.querySelector<HTMLInputElement>("#provider-bundle-test-model")!;
        expect(model.value).toBe("auto");
        expect(model.disabled).toBe(true);
        expect(container.textContent).toContain(i18n.t("providerBundle.testModelFollowsUpstreamHint", { model:"auto" }));
        expect(container.textContent).not.toContain(i18n.t("providerBundle.testModelDefaultHint", { model:"test" }));
      } finally {
        await act(async () => root.unmount()); client.clear(); container.remove();
      }
    }
  });

  it("shares the bound Devin catalog between editable routing and test fields", async () => {
    mocks.accounts = [{
      id: "devin-connected", provider: "devin_oauth", authIdentityGeneration: 1,
      login: "devin-user", email: null, displayName: "Devin", avatar_url: null,
      authenticated_at: 1, is_default: true, github_domain: "",
      subscriptionExpiry: { capability: "automatic", rule: null, ruleNextExpiresAt: null, automaticExpiresAt: null,
        legacyManualExpiresAt: null, manualExpiresAt: null, effectiveExpiresAt: null, source: null, kind: null },
    }];
    mocks.fetchDevinAccountModels.mockImplementation(async (identity, force) => ({
      ...identity, stale: false, source: "devin_cli_model_configs", fetchedAtMs: Date.now(),
      models: force ? [] : [
        { id: "swe-2-1-low", displayName: "SWE-2.1", effort: "low" },
        { id: "swe-2-1-max", displayName: "SWE-2.1", effort: "max" },
      ],
    }));
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    client.setQueryData(["managed-auth-status", "devin_oauth"], { accounts: mocks.accounts, authenticated: true, default_account_id: "devin-connected" });
    client.setQueryData(["account-capabilities"], [{ providerType: "devin_oauth", inferenceBindingSupported: true, credentialOwnership: "managed_account" }]);
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor initialFamilyId="family.devin_oauth" onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      expect(mocks.fetchDevinAccountModels).not.toHaveBeenCalled();
      const next = [...container.querySelectorAll<HTMLButtonElement>("button")]
        .find((button) => button.textContent === i18n.t("common.next"))!;
      await act(async () => next.click());
      await openPanel(container, "#bundle-card-diagnostics");
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-shared-policy");
      const upstream = container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!;
      const probe = container.querySelector<HTMLInputElement>("#provider-bundle-test-model")!;
      expect(upstream.value).toBe("swe-2-1-max");
      expect(probe.value).toBe("swe-2-1-low");
      expect(probe.disabled).toBe(false);
      expect(mocks.fetchDevinAccountModels).toHaveBeenCalledTimes(1);
      expect(mocks.fetchDevinAccountModels).toHaveBeenCalledWith(
        { accountId: "devin-connected", authIdentityGeneration: 1 }, false, expect.any(AbortSignal),
      );
      const choose = probe.parentElement!.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("devinOauth.models.choose")}"]`)!;
      await act(async () => choose.click());
      const max = [...document.querySelectorAll<HTMLButtonElement>('[role="option"]')]
        .find((option) => option.textContent?.includes("swe-2-1-max"))!;
      await act(async () => max.click());
      expect(probe.value).toBe("swe-2-1-max");
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(upstream, "custom-uid");
        upstream.dispatchEvent(new Event("input", { bubbles: true }));
      });
      const refresh = upstream.parentElement!.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("devinOauth.models.refresh")}"]`)!;
      await act(async () => refresh.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.fetchDevinAccountModels.mock.lastCall?.[1]).toBe(true);
      expect(container.textContent).toContain(i18n.t("devinOauth.models.empty"));
      expect(upstream.value).toBe("custom-uid");
      expect(probe.value).toBe("swe-2-1-max");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("hides authentication controls, keeps API Key visible and preserves stored Bearer", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={fixture()} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-app-claude");
      expect(container.textContent).not.toContain(i18n.t("serverProviderForm.binding.authScheme"));
      expect(container.textContent).toContain(i18n.t("providerBundle.apiKey"));
      const advanced = Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
        .find(button => button.textContent === i18n.t("providerBundle.authAdvanced"))!;
      expect(advanced).toBeDefined();
      await act(async () => advanced.click());
      expect(container.textContent).toContain(i18n.t("serverProviderForm.binding.authScheme"));
      expect(container.textContent).toContain("Authorization: Bearer");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await act(async () => root.unmount()); client.clear(); container.remove();
    }
  });

  it("stops before any writes on a typed draft conflict and does not ask for refresh", async () => {
    mocks.validateBundleDraft.mockRejectedValue(new HttpResponseError("carrier mismatch", 409, {
      code: "tokenswitch_share_credential_source_mismatch",
      details: { reason: "auth_mismatch", app: "codex", firstApp: "claude" },
    }));
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={fixture()} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await act(async () => {
        const input = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Renamed");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      expect(mocks.validateBundleDraft).toHaveBeenCalledTimes(1);
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(mocks.shareSave).not.toHaveBeenCalled();
      expect(mocks.toastError).toHaveBeenCalledWith(expect.stringContaining(i18n.t("providerBundle.sharePreflight.auth_mismatch")));
      expect(container.textContent).toContain(i18n.t("serverProviderForm.binding.authScheme"));
      expect(container.querySelector("#bundle-field-customBinding-codex")).not.toBeNull();
      expect(Object.keys(localStorage).some(key => key.startsWith("provider-disclosures:"))).toBe(false);
      const advanced = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("providerBundle.authAdvanced"))!;
      await act(async () => advanced.click());
      expect(advanced.getAttribute("aria-expanded")).toBe("false");
    } finally {
      await act(async () => root.unmount()); client.clear(); container.remove();
    }
  });
  it("keeps Share retry enabled after Provider saves, without writing Provider twice", async () => {
    const bundle = fixture();
    const saved = { ...bundle, name: "Renamed", revision: 2 };
    mocks.upsertBundle.mockResolvedValue(saved);
    mocks.shareSave.mockRejectedValueOnce(new Error("Share temporarily unavailable"))
      .mockResolvedValueOnce(undefined);
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(
        <QueryClientProvider client={client}>
          <ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
        </QueryClientProvider>,
      ));
      await act(async () => {
        const input = document.querySelector<HTMLInputElement>("#bundle-field-name")!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Renamed");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
      expect(mocks.shareSave).toHaveBeenCalledTimes(1);
      expect(mocks.toastError).toHaveBeenCalledWith(i18n.t("providerBundle.shareSaveFailed", { error: "Share temporarily unavailable" }));
      expect(mocks.onSaved).not.toHaveBeenCalled();
      expect(saveButton().disabled).toBe(false);
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
      expect(mocks.shareSave).toHaveBeenCalledTimes(2);
      expect(mocks.onSaved).toHaveBeenCalledWith(saved);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("keeps Share completion retryable after a lost Provider response is safely reconciled", async () => {
    const bundle = fixture();
    const saved = { ...bundle, name: "Renamed", revision: 2 };
    mocks.upsertBundle.mockRejectedValue(new TypeError("Failed to fetch"));
    mocks.getBundle.mockResolvedValue(saved);
    mocks.shareSave.mockResolvedValue(undefined);
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(
        <QueryClientProvider client={client}>
          <ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
        </QueryClientProvider>,
      ));
      await act(async () => {
        const input = document.querySelector<HTMLInputElement>("#bundle-field-name")!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Renamed");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
      expect(mocks.getBundle).toHaveBeenCalledWith(bundle.id);
      expect(mocks.shareSave).not.toHaveBeenCalled();
      expect(mocks.onSaved).not.toHaveBeenCalled();
      expect(saveButton().disabled).toBe(false);
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
      expect(mocks.shareSave).toHaveBeenCalledTimes(1);
      expect(mocks.onSaved).toHaveBeenCalledWith(saved);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });
});


it("reviews after cancellation and replays a reviewed Share save after losing the response", async () => {
  const bundle = fixture();
  const saved = { ...bundle, name: "Renamed", revision: 2 };
  mocks.shares = [{ id: "cap-share", name: "Capability", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com", freeAccess: false,
    shareSlug: "cap-share", status: "active", tokenLimit: -1, parallelLimit: -1, expiresAt: "2099-12-31T23:59:59Z", configRevision: 1,
    grantCapabilityPolicy: true, userGrants: {
      "alice@example.com": { email: "alice@example.com", active: true, role: "shareto", revision: 7,
        policy: { tokenPeriod: "lifetime", tokenLimit: 100_000, allowedOperations: [] } },
    }, bankedResetExpiryLeadMinutes: 60 } as ShareRecord];
  mocks.upsertBundle.mockResolvedValue(saved);
  mocks.previewGrant.mockResolvedValue({ ready: true, expiresAt: Date.now() + 60_000, previewCredential: "reviewed-ticket",
    requiredAcknowledgements: [{ scope: "alice@example.com", operation: "tool.web_search", condition: "gap" }] });
  const confirmation = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  const alice = mocks.shares[0].userGrants!["alice@example.com"];
  mocks.shareSave.mockRejectedValueOnce(new TypeError("Connection closed")).mockResolvedValue({
    ...mocks.shares[0], userGrants: { "alice@example.com": { ...alice, policy: { ...alice.policy, allowedOperations: ["tool.web_search"] } } },
  });
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container), client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} /></QueryClientProvider>));
    await act(async () => {
      const input = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Renamed");
      input.dispatchEvent(new Event("input", { bubbles: true }));
      [...container.querySelectorAll("button")].find(button => button.textContent === "Allow search for Alice")!.click();
    });
    await act(async () => saveButton().click());
    expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
    expect(mocks.previewGrant).toHaveBeenCalledTimes(1);
    expect(mocks.shareSave).not.toHaveBeenCalled();
    expect(saveButton().disabled).toBe(false);
    await act(async () => saveButton().click());
    expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
    expect(mocks.previewGrant).toHaveBeenCalledTimes(2);
    expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({
      grantCapabilityEdits: { "alice@example.com": { operations: ["tool.web_search"], expectedRevision: 7 } },
      capabilityConsent: { credential: "reviewed-ticket", acceptUncovered: ["gap"] },
    }));
    expect(mocks.onSaved).not.toHaveBeenCalled();
    mocks.shares = [{ ...mocks.shares[0], configRevision: 2 }];
    mocks.previewGrant.mockRejectedValue(new HttpResponseError("Share changed", 409));
    await act(async () => saveButton().click());
    expect(mocks.upsertBundle).toHaveBeenCalledTimes(1);
    expect(mocks.previewGrant).toHaveBeenCalledTimes(2);
    expect(confirmation).toHaveBeenCalledTimes(2);
    expect(mocks.shareSave).toHaveBeenCalledTimes(2);
    expect(mocks.shareSave.mock.calls[1][0]).toEqual(mocks.shareSave.mock.calls[0][0]);
    expect(mocks.onSaved).toHaveBeenCalledWith(saved);
  } finally {
    confirmation.mockRestore();
    await act(async () => root.unmount());
    client.clear(); container.remove();
  }
});

describe("Provider Bundle editor Router sync outcome", () => {
  function boundShare(bundle: ProviderBundleView): ShareRecord {
    return normalizeShareRecord({ id: "sync-share", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com",
      status: "active", shareSlug: "sync-share", expiresAt: "2099-01-01T00:00:00Z", configRevision: 1 })!;
  }

  async function renameAndSave(bundle: ProviderBundleView, run: (container: HTMLElement) => Promise<void>) {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await act(async () => {
        const input = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "Renamed");
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => saveButton().click());
      await run(container);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  }

  it("does not report success while the Router has not taken the save", async () => {
    const bundle = fixture();
    const share = boundShare(bundle);
    mocks.shares = [share];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Renamed", revision: 2 });
    mocks.shareSave.mockResolvedValue({ ...share, configRevision: 2, routerSync: { status: "pending" } });
    await renameAndSave(bundle, async () => {
      expect(mocks.shareSave).toHaveBeenCalledTimes(1);
      expect(mocks.toastWarning).toHaveBeenCalledWith(i18n.t("providerBundle.shareRouterPending"), expect.anything());
      expect(mocks.toastSuccess).not.toHaveBeenCalled();
      expect(mocks.toastError).not.toHaveBeenCalled();
    });
  });

  it("reports success only when the Router holds the save", async () => {
    const bundle = fixture();
    const share = boundShare(bundle);
    mocks.shares = [share];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Renamed", revision: 2 });
    mocks.shareSave.mockResolvedValue({ ...share, configRevision: 2, routerSync: { status: "synced" } });
    await renameAndSave(bundle, async () => {
      expect(mocks.toastSuccess).toHaveBeenCalledTimes(1);
      expect(mocks.toastWarning).not.toHaveBeenCalled();
      expect(mocks.onSaved).toHaveBeenCalledTimes(1);
    });
  });

  it("shows the Market copy beside the access mode when the Router refuses public free access", async () => {
    const bundle = fixture();
    const share = boundShare(bundle);
    mocks.shares = [share];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Renamed", revision: 2 });
    mocks.shareSave.mockRejectedValue(new HttpResponseError("Share is listed on the Market", 409, {
      code: "SHARE_FREE_ACCESS_MARKET_CONFLICT", retryable: false,
      details: { shareId: share.id, activeListings: 1, activeRentals: 0 },
    }));
    const copy = i18n.t("providerBundle.shareFreeAccessMarketConflict");
    await renameAndSave(bundle, async (container) => {
      expect(mocks.shareSave).toHaveBeenCalledTimes(1);
      expect(container.querySelector("#bundle-share-access-error")?.textContent).toBe(copy);
      expect(mocks.toastError).toHaveBeenCalledWith(i18n.t("providerBundle.shareSaveFailed", { error: copy }));
      expect(mocks.toastSuccess).not.toHaveBeenCalled();
      expect(mocks.onSaved).not.toHaveBeenCalled();
    });
  });

  it("shows the Market copy when the save comes back rejected by the Router", async () => {
    const bundle = fixture();
    const share = boundShare(bundle);
    mocks.shares = [share];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Renamed", revision: 2 });
    mocks.shareSave.mockResolvedValue({ ...share, configRevision: 2,
      routerSync: { status: "rejected", code: "SHARE_FREE_ACCESS_MARKET_CONFLICT", message: "listed" } });
    const copy = i18n.t("providerBundle.shareFreeAccessMarketConflict");
    await renameAndSave(bundle, async (container) => {
      expect(container.querySelector("#bundle-share-access-error")?.textContent).toBe(copy);
      expect(mocks.toastError).toHaveBeenCalledWith(copy, expect.anything());
      expect(mocks.toastSuccess).not.toHaveBeenCalled();
      expect(mocks.onSaved).not.toHaveBeenCalled();
    });
  });
});
