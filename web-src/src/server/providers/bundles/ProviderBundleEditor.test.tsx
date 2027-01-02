import { beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import type { ShareRecord } from "@/lib/api/share";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ProviderBundleView, ProviderBundleWriteDraft } from "@/lib/api/providers";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { familyById } from "@/server/providerRegistry";
import i18n from "@/i18n";
import * as runtime from "@/lib/runtime";
import { HttpResponseError } from "@/lib/runtime";
import { OWNER_SCOPE, WorkspaceScope, type WorkspaceScopeValue } from "@/lib/workspaceScope";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { formatTokenAmount } from "@/utils/shareFormUtils";
import { formatShareTokens } from "@/utils/shareUtils";
import { visitSection } from "./editorTestUtils";
import { ProviderBundleEditor } from "./ProviderBundleEditor";
import { ProviderBundlesPage } from "./ProviderBundlesPage";
import { useServerNavigation } from "@/hooks/useServerNavigation";

function Bundles() {
  return <ProviderBundlesPage navigation={useServerNavigation()} />;
}

const mocks = vi.hoisted(() => ({
  requests: vi.fn(), overview: vi.fn(), connectInfo: vi.fn(), publicStatus: vi.fn(), tunnelStatus: vi.fn(),
  getCredential:vi.fn(), upsertBundle: vi.fn(), getBundle: vi.fn(), shareSave: vi.fn(), toastError: vi.fn(), onSaved: vi.fn(),
  toastSuccess: vi.fn(), toastWarning: vi.fn(),
  validateBundleDraft: vi.fn(), checkBundleDraft: vi.fn(), previewGrant: vi.fn(), preflight: vi.fn(),
  previewBundleRebind: vi.fn(), applyBundleRebind: vi.fn(),
  shares: [] as ShareRecord[]|undefined,
  shareReadError:false, refetch:vi.fn(), realGrants: false,
  fetchOAuthModelMenu: vi.fn(), fetchBuddyAccountModels: vi.fn(), fetchDevinAccountModels: vi.fn(), fetchSavedModels: vi.fn(),
  getBundles: vi.fn(), getBundleDeletePreview: vi.fn(),
  streamFirstByteTimeoutSeconds: 300,
  accounts: [] as ManagedAuthAccount[],
}));
vi.mock("@/lib/api/usage", () => ({ usageApi: { overview: mocks.overview, requests: mocks.requests } }));
vi.mock("@/lib/query/providerHealth", () => ({ useProviderHealth: () => ({}), useProviderHealthMap: () => ({}) }));
vi.mock("sonner", () => ({ toast: { error: mocks.toastError, success: mocks.toastSuccess, warning: mocks.toastWarning } }));
vi.mock("@/lib/api/providers", () => ({ providersApi: {
  getCredential:mocks.getCredential, upsertBundle: mocks.upsertBundle,
  getBundle: mocks.getBundle,
  getBundles: mocks.getBundles,
  getBundleDeletePreview: mocks.getBundleDeletePreview,
  validateBundleDraft: mocks.validateBundleDraft,
  previewBundleRebind: mocks.previewBundleRebind,
  applyBundleRebind: mocks.applyBundleRebind,
  checkBundleDraft: mocks.checkBundleDraft,
  fetchOAuthModelMenu: mocks.fetchOAuthModelMenu,
  fetchBuddyAccountModels: mocks.fetchBuddyAccountModels,
  fetchDevinAccountModels: mocks.fetchDevinAccountModels,
  fetchSavedModels: mocks.fetchSavedModels,
  fetchZenModels: async () => ({ source: "opencode_zen_live_model_catalog", stale: false, fetchedAtMs: 1, models: [] }),
  getRequestDefaults: async () => ({
    requestTimeoutSeconds: 300,
    streamFirstByteTimeoutSeconds: mocks.streamFirstByteTimeoutSeconds,
    streamIdleTimeoutSeconds: 300,
  }),
  getHealthCheckConfig: async () => ({ timeoutSeconds: 30, maxRetries: 0, degradedThresholdSeconds: 10, testModels: { claude: "test", codex: "test", gemini: "test" } }),
} }));
vi.mock("@/lib/api/share", async (original) => ({
  ...await original<typeof import("@/lib/api/share")>(),
  shareApi: { getConnectInfo: mocks.connectInfo, getClientTunnelStatus: mocks.publicStatus, getTunnelStatus: mocks.tunnelStatus,
    accountResetDetails: async () => undefined, suggestShareSlug:async()=>({subdomain:"generated-demo"}), saveProviderBundleShare: mocks.shareSave, preflightProviderBundleShare: mocks.preflight, previewGrantCapabilities: mocks.previewGrant },
}));
vi.mock("@/lib/query", async (original) => ({
  ...await original<typeof import("@/lib/query")>(),
  useManagedAccountsQuery: () => ({ data: mocks.accounts }),
  useSharesQuery: () => ({ data: mocks.shares,isError:mocks.shareReadError,refetch:mocks.refetch }),
  useClientTunnelQuery: () => ({ data: { config: { ownerEmail: "owner@example.com" } } }),
}));
vi.mock("@/components/providers/ShareUserGrantsEditor", async (original) => {
  const { ShareUserGrantsEditor } = await original<typeof import("@/components/providers/ShareUserGrantsEditor")>();
  return { ShareUserGrantsEditor: (props: Parameters<typeof ShareUserGrantsEditor>[0]) => {
    if (mocks.realGrants) return <ShareUserGrantsEditor {...props} />;
    const { grantCapabilities, value, onChange } = props;
    return grantCapabilities ? <button type="button" onClick={() => {
    const alice = value["alice@example.com"];
    onChange({ ...value, "alice@example.com": { ...alice, policy: { ...alice.policy, allowedOperations: ["tool.web_search"] } } });
  }}>Allow search for Alice</button> : null;
  }};
});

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

function setRuntime(
  codex: NonNullable<ProviderBundleView["surfaces"]["codex"]>,
  id: string,
  blocked?: string[],
) {
  codex.runtime = {
    providerKey: { app: "codex", providerId: id },
    providerRevision: codex.revision,
    profileId: codex.profileId!,
    profileSchemaRevision: 1,
    driverId: "http.openai_responses",
    driverContractRevision: 1,
    endpoint: "https://example.invalid/v1",
    upstreamProtocol: "open_ai_responses",
    outboundIdentityPolicy: {},
    authRef: {},
    driverOptions: {},
    configurationState: "ready",
    modelPolicy: {
      mode: "passthrough",
      requestFilter: blocked ? { mode: "denylist", models: blocked } : undefined,
    },
    probePolicyFingerprint: "probe",
    runtimeFingerprint: "saved-codex",
    transportPolicy: { timeoutMs: 5_000, redirectPolicy: "same_origin", directConnection: true },
  };
}
function modelGroups(container: Element) {
  return Array.from(container.querySelectorAll<HTMLElement>('fieldset[role="radiogroup"]'));
}

function chooseModel(value: string, root: ParentNode = document) {
  const radio = root.querySelector<HTMLInputElement>('input[type="radio"][value="' + value + '"]');
  expect(radio, value).not.toBeNull();
  return act(async () => radio!.click());
}

async function openPanel(container: Element, selector: string) {
  await visitSection(container, selector);
  const trigger = container.querySelector<HTMLButtonElement>(selector);
  expect(trigger, selector).not.toBeNull();
  if (trigger!.getAttribute("aria-expanded") === "false")
    await act(async () => trigger!.click());
}

function saveButton(): HTMLButtonElement {
  const button = Array.from(document.querySelectorAll<HTMLButtonElement>("button"))
    .find(button => button.textContent === i18n.t("common.save"));
  if (!button) throw new Error("save button missing");
  return button;
}

beforeEach(() => {
  window.history.replaceState(null, "", "/?embed=1");
  localStorage.clear();
  vi.resetAllMocks();
  mocks.overview.mockRejectedValue(new Error("offline"));
  mocks.accounts = [];
  mocks.shares = [];
  mocks.streamFirstByteTimeoutSeconds = 300;
  mocks.shareReadError=false;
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
      options: { bundles?: ProviderBundleView[]; initialSection?: "model" | "repair" | import("./bundleShare").ShareFocus; duplicate?: boolean } = {}, remount=true) => {
      await act(async () => root.render(<QueryClientProvider client={client}><WorkspaceScope.Provider value={scope}>
        <ProviderBundleEditor key={remount?++visit:visit} bundle={bundle} {...options} onSaved={mocks.onSaved} onCancel={cancel} />
      </WorkspaceScope.Provider></QueryClientProvider>));
    };
    const create = (initialFamilyId?: string) => act(async () => root.render(<QueryClientProvider client={client}>
      <ProviderBundleEditor initialFamilyId={initialFamilyId} onSaved={mocks.onSaved} onCancel={cancel} />
    </QueryClientProvider>));
    const expanded = (id: string) => container.querySelector("#" + id)?.getAttribute("aria-expanded");
    const close = async () => { await act(async () => root.unmount()); client.clear(); container.remove(); };
    return { container, client, render, create, expanded, cancel, close };
  }

  const inputValue = (field: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    const proto =
      field instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const control = (key: string, root: ParentNode = document) =>
    Array.from(root.querySelectorAll("button")).find((b) => b.textContent === i18n.t(key))!;

  it.each(["card", "editor"])("preserves the open %s connection and its watch across temporary Router sync loss", async entry => {
    const bundle = fixture();
    const share = normalizeShareRecord({
      id: "resuming", bindings: { codex: bundle.id, claude: bundle.id }, status: "active",
      subdomain: "resuming--client", configRevision: 3, routerSync: { status: "synced" },
    })!;
    mocks.shares = [share];
    mocks.getBundles.mockResolvedValue([bundle]);
    mocks.connectInfo.mockResolvedValue({ shareId: share.id, subdomain: share.subdomain,
      routerDomain: "example.test", tunnelUrl: "https://example.test", note: "",
      snippets: [{ app: "claude", env: {} }, { app: "codex", env: {} }] });
    mocks.requests.mockResolvedValue({ data: [], meta: { generatedAtMs: 100000, fromMs: 0 } });
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
    const render = () => act(async () => root.render(<QueryClientProvider client={client}>
      <Bundles />
    </QueryClientProvider>));
    const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]')!;
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now());
    try {
      await render();
      if (entry === "editor") {
        const edit = () => container.querySelector<HTMLButtonElement>('article button[title="' + i18n.t("providerBundle.editShare") + '"]');
        await vi.waitFor(() => expect(edit()).toBeTruthy());
        await act(async () => edit()!.click());
      }
      await vi.waitFor(() => expect(control("connection.connect", container)).toBeTruthy());
      await act(async () => control("connection.connect", container).click());
      await vi.waitFor(() => expect(control("Codex", dialog())).toBeTruthy());
      await act(async () => control("Codex", dialog()).click());
      await act(async () => control("connection.once", dialog()).click());
      const os = dialog().querySelector("select")!;
      await act(async () => {
        os.value = "windows";
        os.dispatchEvent(new Event("change", { bubbles: true }));
      });
      const original = dialog();
      const scroll = () => dialog().querySelector<HTMLElement>(".overflow-y-auto")!;
      scroll().scrollTop = 141;
      scroll().dispatchEvent(new Event("scroll"));
      const baseline = mocks.requests.mock.calls.filter(([q]) => q.app === "codex").length;
      expect(baseline).toBeGreaterThan(0);
      mocks.shares = [{ ...share, routerSync: { status: "pending" } }];
      await render();
      expect(dialog() === original).toBe(true);
      expect(dialog().textContent).toContain(i18n.t("connection.unavailable"));
      expect(dialog().querySelector("pre")).toBeNull();
      clock.mockReturnValue(Date.now() + 30000);
      mocks.requests.mockResolvedValue({ data: [], meta: { generatedAtMs: 130000, fromMs: 0 } });
      mocks.shares = [share];
      await render();
      expect(control("Codex", dialog()).getAttribute("aria-pressed")).toBe("true");
      expect(control("connection.once", dialog()).getAttribute("aria-pressed")).toBe("true");
      expect(dialog().querySelector("select")?.value).toBe("windows");
      expect(scroll().scrollTop).toBe(141);
      expect(mocks.requests.mock.calls.at(-1)?.[0]).toMatchObject({ app: "codex", fromMs: 100000 });
      if (entry === "card") {
        mocks.shares = [{ ...share, status: "paused", routerSync: { status: "pending" } }];
        await render();
        expect(dialog() === original).toBe(false);
        expect(dialog().querySelector("pre")).toBeNull();
      }
    } finally {
      clock.mockRestore();
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  function stoppedShare(bundle: ProviderBundleView, expiresAt?: string) {
    const share = normalizeShareRecord({
      id: "limit-test", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com",
      status: "exhausted", shareSlug: "limit-test", configRevision: 1,
      tokenLimit: 3140, tokensUsed: 4070, expiresAt,
    })!;
    mocks.shares = [share];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    mocks.shareSave.mockResolvedValue({ ...share, configRevision: 2 });
  }

  const friend = (email: string) => ({
    email, role: "shareto" as const, active: true, manager: "manual" as const,
    policy: { tokenPeriod: "lifetime" as const, parallelLimit: 10 },
  });

  it.each([
    [1, "ready"], [3, "ready"], [11, "ready"], [1, "ownerOnly"], [1, "paused"], [1, "expired"],
    [1, "exhausted"], [1, "offline"], [1, "shareOffline"], [1, "free"], [1, "failed"],
    [1, "mismatch"], [1, "tenant"], [1, "rejected"], [0, "edited"], [1, "userExpired"],
  ] as const)("handles %i new recipients after a %s save", async (count, state) => {
    const bundle = fixture();
    const share = normalizeShareRecord({
      id: "demo&1", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com",
      name: "Private service name", apiKey: "internal-only", status: "active", shareSlug: "sample",
      subdomain: "sample--client", configRevision: 1, ownerOnly: state === "ownerOnly",
      freeAccess: state === "free", userGrants: {
        "old@example.com": { ...friend("old@example.com"), policy: { tokenPeriod: "lifetime", parallelLimit: 7 } },
        "market@example.com": { ...friend("market@example.com"), manager: "routerShareMarket" },
        "buyer@example.com": { ...friend("buyer@example.com"), role: "token_market" },
      },
    })!;
    mocks.realGrants = true;
    mocks.shares = [share];
    mocks.getBundles.mockResolvedValue([bundle]);
    const emails = Array.from({ length: count }, (_, i) => "guest" + i + "@example.com");
    const saved = { ...share, configRevision: 2,
      ...(state === "rejected" ? { routerSync: { status: "rejected" as const } } : {}),
      status: state === "paused" ? "paused" : "active",
      ...(state === "expired" ? { expiresAt: "2020-01-01T00:00:00Z" } : {}),
      ...(state === "exhausted" ? { tokenLimit: 5, tokensUsed: 5 } : {}),
      userGrants: { ...share.userGrants, ...Object.fromEntries(emails.map(email => [email, friend(email)])) },
    };
    if (state === "userExpired") saved.userGrants[emails[0]].policy.expiresAt = 1;
    if (state === "failed") mocks.shareSave.mockRejectedValue(new Error("save failed"));
    else mocks.shareSave.mockImplementation(async () => { mocks.shares = [saved]; return saved; });
    mocks.connectInfo.mockResolvedValue({ shareId: share.id, subdomain: state === "mismatch" ? "another" : share.subdomain,
      routerDomain: "router.example.com", tunnelUrl: "https://unexpected.invalid", note: "internal-only",
      snippets: [{ app: "codex", env: { OPENAI_API_KEY: "internal-only" } }] });
    mocks.publicStatus.mockResolvedValue({ info: { healthy: state !== "offline" } });
    mocks.tunnelStatus.mockResolvedValue({ info: { healthy: state !== "shareOffline" } });
    const clipboard = vi.spyOn(await import("@/lib/clipboard"), "copyText").mockResolvedValue();
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      const scope: WorkspaceScopeValue = state === "tenant" ? { role: "tenant", commands: null } : OWNER_SCOPE;
      await act(async () => root.render(<QueryClientProvider client={client}><WorkspaceScope.Provider value={scope}>
        <Bundles />
      </WorkspaceScope.Provider></QueryClientProvider>));
      const openShare = async () => {
        const selector = 'article button[title="' + i18n.t("providerBundle.editShare") + '"]';
        await vi.waitFor(() => expect(container.querySelector(selector)).toBeTruthy());
        await act(async () => container.querySelector<HTMLButtonElement>(selector)!.click());
        await vi.waitFor(() => expect(document.getElementById("bundle-share-add")).toBeTruthy());
      };
      await openShare();
      if (state === "edited") {
        const row = Array.from(container.querySelectorAll("tbody tr")).find(tr => tr.textContent?.includes("old@example.com"))!;
        await act(async () => row.querySelector<HTMLButtonElement>('button[title="' + i18n.t("common.edit") + '"]')!.click());
        await act(async () => inputValue(document.querySelector("#share-user-parallel")!, "3"));
        await act(async () => control("common.done", document.querySelector('[role="dialog"]')!).click());
      }
      for (const email of emails) {
        await act(async () => document.getElementById("bundle-share-add")!.click());
        await act(async () => inputValue(document.querySelector("#share-user-email")!, email));
        await act(async () => control("common.add", document.querySelector('[role="dialog"]')!).click());
      }
      const copyButtons = () => Array.from(document.querySelectorAll("button")).filter(b => b.textContent === i18n.t("share.invite.copy"));
      const before = copyButtons().length;
      await vi.waitFor(() => expect(document.activeElement?.id || document.activeElement?.getAttribute("title"))
        .toBe(state === "edited" ? i18n.t("common.edit") : "bundle-share-add"));
      await act(async () => saveButton().click());
      expect(mocks.shareSave).toHaveBeenCalledOnce();
      if (count) expect(JSON.parse(JSON.stringify(mocks.shareSave.mock.calls[0][0].userGrantEdits))).toEqual(
        Object.fromEntries(emails.map(email => [email, { expectedRevision: 0, policy: friend(email).policy }])));
      const dialog = document.querySelector('[role="dialog"]');
      if (["free", "failed", "tenant", "rejected", "edited"].includes(state)) {
        expect(before).toBe(state === "tenant" || state === "free" ? 0 : 1);
        expect(dialog).toBeNull();
        expect(mocks.connectInfo).not.toHaveBeenCalled();
        return;
      }
      expect(dialog?.textContent).toContain(i18n.t("share.invite.manual"));
      expect(before).toBe(1);
      if (state !== "ready") {
        expect(dialog?.textContent).toContain(i18n.t("share.invite.blocked"));
        expect(dialog?.textContent).toContain(i18n.t("share.invite." + (state === "mismatch" ? "unavailable" : state), { email: emails[0] }));
        expect(copyButtons()).toHaveLength(0);
        return;
      }
      expect(copyButtons()).toHaveLength(count);
      for (const [i, button] of copyButtons().entries()) {
        const message = button.closest("section")!.querySelector("p")!.textContent!;
        expect(message).toContain("https://router.example.com/?focusKind=share&focusId=demo%261");
        expect(message).toContain("sample--client");
        expect(message).toContain(emails[i]);
        expect(message).not.toMatch(/internal-only|invalid|Private service|owner@|old@/);
        expect(emails.filter(email => message.includes(email))).toEqual([emails[i]]);
        await act(async () => button.click());
        expect(clipboard).toHaveBeenLastCalledWith(message);
        if (count > 1) expect(button.closest("section")!.textContent).toContain(i18n.t("connection.copied"));
      }
      await act(async () => control("common.done", dialog!).click());
      await vi.waitFor(() => expect(document.activeElement?.getAttribute("aria-label")).toBe(i18n.t("common.refresh")));
      await openShare();
      expect(copyButtons()).toHaveLength(count + 1);
      const again = copyButtons().find(b => b.closest("tr")!.textContent!.includes(emails[0]))!;
      expect(again.title).toBe(i18n.t("share.invite.copy"));
      expect(again.getAttribute("aria-label")).toContain(emails[0]);
      expect(again.querySelector("svg")).toBeTruthy();
      await act(async () => again.click());
      expect(clipboard.mock.calls.at(-1)).toEqual(clipboard.mock.calls[0]);
    } finally {
      mocks.realGrants = false;
      clipboard.mockRestore();
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it.each([
    ["zh", "更新地址前缀失败：原因", "地址前缀已更新", "按名称或地址前缀搜索"],
    ["zh-TW", "更新地址前綴失敗：原因", "地址前綴已更新", "依名稱或地址前綴搜尋"],
  ])("uses natural Chinese spacing for address prefix messages in %s", (lng, failure, success, search) => {
    expect(i18n.t("share.toast.updateSubdomainError", { lng, error: "原因" })).toBe(failure);
    expect(i18n.t("share.toast.updateSubdomainSuccess", { lng })).toBe(success);
    expect(i18n.t("share.search", { lng })).toBe(search);
  });

  it.each(["zh", "zh-TW", "en", "ja"])("includes localized invitation and address guidance in %s", lang => {
    for (const key of ["invite.message", "invite.copy", "invite.manual", "invite.linkHint", "endpointHint", "userLimit.optional", "userLimit.unsaved"]) {
      expect(i18n.getResource(lang, "translation", "share." + key), key).toBeTruthy();
    }
    expect(i18n.getResource(lang, "translation", "share.shareSlug")).not.toMatch(/slug/i);
  });

  it("opens the caller and focuses the denied operation after preview", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    const email = "alice@example.com";
    Object.assign(mocks.shares![0], { grantCapabilityPolicy: true, configRevision: 1, userGrants: {
      [email]: { email, active: true, role: "shareto", revision: 1, policy: { tokenPeriod: "lifetime" } },
    } });
    mocks.realGrants = true;
    mocks.previewGrant.mockResolvedValue({ ready: true, rows: [
      { operation: "tool.web_search", available: true, selected: false, needsReconfirm: false },
    ] });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: { email, operation: "tool.web_search" } });
      await vi.waitFor(() => expect(document.activeElement?.id).toMatch(/tool.web_search$/));
      expect(document.querySelector<HTMLInputElement>("#share-user-email")?.value).toBe(email);
    } finally { mocks.realGrants = false; await view.close(); }
  });

  it("focuses the blocked caller search, add button and total concurrency limit", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    const email = "alice@example.com";
    mocks.realGrants = true;
    try {
      for (const [initialSection, id] of [[{ email }, "search"], ["addUser", "add"], ["parallel", "parallel-limit"], ["ownerOnly", "owner-only"]] as const) {
        await view.render(bundle, OWNER_SCOPE, { initialSection });
        await vi.waitFor(() => expect(document.activeElement?.id).toBe("bundle-share-" + id));
        expect(view.container.querySelector<HTMLInputElement>("#bundle-share-search")?.value).toBe(id === "search" ? email : undefined);
      }
    } finally { mocks.realGrants = false; await view.close(); }
  });

  it.each([12345678, 0, -1])("opens saved limit %i without rounding or marking it dirty", async tokenLimit => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    Object.assign(mocks.shares![0], { tokenLimit, status: "active", tokensUsed: 0 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "quota" });
      const field = view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
      expect(field.value).toBe(tokenLimit < 0 ? "" : String(tokenLimit));
      expect(saveButton().disabled).toBe(true);
      if (!tokenLimit) expect(view.container.textContent).toContain(i18n.t("provider.share.limitLegacyZero"));
      if (tokenLimit > 0) {
        await act(async () => inputValue(field, "12,345,678"));
        expect(saveButton().disabled).toBe(true);
      }
    } finally { await view.close(); }
  });

  it.each([20, 19, 0, null])("reads seven days once and estimates only with enough usage (%s)", async successCount => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    if (successCount != null) mocks.overview.mockResolvedValue({ data: { metrics: {
      successCount, processedTokens: successCount * 160000,
    } } });
    mocks.realGrants = true;
    try {
      await view.render(bundle);
      expect(mocks.overview).not.toHaveBeenCalled();
      await visitSection(view.container, "access");
      const field = view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
      const note = () => document.getElementById(field.getAttribute("aria-describedby")!)!;
      const hint = i18n.t("provider.share.tokenLimitHint");
      for (const input of ["", "50x"]) {
        await act(async () => inputValue(field, input));
        expect(note().textContent).toContain(hint);
      }
      await act(async () => inputValue(field, "50 M"));
      expect(note().textContent).not.toContain(hint);
      const reference = document.getElementById(field.id + "-reference");
      if (successCount === 20) {
        expect(reference?.textContent).toContain(i18n.t("share.userLimit.recentUsage", {
          total: i18n.language.startsWith("en") ? "3.2M" : "320 万",
          average: i18n.language.startsWith("en") ? "160K" : "16 万",
        }));
        expect(note().textContent).toContain("312");
        await act(async () => inputValue(field, "1M"));
        expect(note().querySelector(".text-warning")?.textContent).toContain("6");
      } else {
        expect(note().textContent).not.toContain("312");
        if (successCount === null) expect(reference).toBeNull();
        else expect(reference?.textContent).toBe(i18n.t("share.userLimit.typicalUsage"));
      }
      await visitSection(view.container, "connection");
      await visitSection(view.container, "access");
      await act(async () => document.getElementById("bundle-share-add")!.click());
      await act(async () => document.querySelector<HTMLButtonElement>('[aria-controls="share-user-limits"]')!.click());
      expect(document.getElementById("share-user-token-reference")?.textContent).toBe(reference?.textContent);
      expect(mocks.overview).toHaveBeenCalledOnce();
      const query = mocks.overview.mock.calls[0][0];
      expect(query).toMatchObject({ bundleId: bundle.id, usageState: "reported_tokens", outcome: "success" });
      expect(query.toMs - query.fromMs).toBe(7 * 86400000);
    } finally { mocks.realGrants = false; await view.close(); }
  });

  it("estimates remaining requests, including a pending reset and a positive remainder below one request", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    mocks.shares![0].tokensUsed = 49_000_000;
    mocks.overview.mockResolvedValue({ data: { metrics: { successCount: 20, processedTokens: 3_200_000 } } });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "quota" });
      const field = view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
      const live = document.querySelector("#bundle-share-token-limit-note [aria-live]")!;
      const format = (value: number) => formatTokenAmount(value, i18n.language);
      await act(async () => inputValue(field, "50M"));
      expect.soft(live.querySelector(".text-warning")?.textContent).toBe(i18n.t("share.userLimit.remainingEstimate", {
        value: format(50_000_000), requests: "6",
      }));
      expect(field.parentElement?.textContent).toContain("(98%)");
      await act(async () => control("shareLimits.clear", view.container).click());
      expect(live.textContent).toBe(i18n.t("share.userLimit.requestEstimate", { value: format(50_000_000), requests: "312" }));
      expect(live.querySelector(".text-warning")).toBeNull();
      await act(async () => control("shareLimits.undo", view.container).click());
      await act(async () => inputValue(field, "49,000,001"));
      expect.soft(live.querySelector(".text-warning")?.textContent).toBe(i18n.t("share.userLimit.belowOneRequest", {
        value: format(49_000_001),
      }));
      for (const input of ["49M", "1"]) {
        await act(async () => inputValue(field, input));
        expect.soft(live.textContent).toBe(i18n.t("provider.share.quotaStop", { used: format(49_000_000) }));
        expect.soft(field.parentElement?.textContent).not.toContain("%");
      }
    } finally { await view.close(); }
  });

  it("warns at the total already used until the clear is staged", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "quota" });
      const field = view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
      const warning = () => document.getElementById(field.id + "-stop");
      await act(async () => inputValue(field, "4,070"));
      expect(warning()?.classList.contains("text-warning")).toBe(true);
      expect(saveButton().disabled).toBe(false);
      await act(async () => control("shareLimits.clear", view.container).click());
      expect(warning()).toBeNull();
      await act(async () => control("shareLimits.undo", view.container).click());
      expect(warning()).toBeTruthy();
      await act(async () => inputValue(field, "4071"));
      expect(warning()).toBeNull();
    } finally { await view.close(); }
  });

  it("focuses the total limit and offers one save to resume after raising or clearing it", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle);
    const click = (key: string) => act(async () => control(key, view.container).click());
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "quota" });
      const field = view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
      await vi.waitFor(() => expect(document.activeElement?.id).toBe(field.id));
      expect(view.container.textContent).toContain(i18n.t("shareLimits.quota"));
      expect(view.container.textContent).toContain(i18n.t("shareLimits.total", { used: "4,070", limit: "3,140" }));
      expect(view.container.textContent).not.toContain("129.6%");
      await act(async () => inputValue(field, "100000"));
      expect(control("shareLimits.saveResume")).toBeTruthy();
      expect(view.container.textContent).toContain(i18n.t("shareLimits.ready"));
      await act(async () => inputValue(field, "3140"));
      expect(saveButton().disabled).toBe(true);
      await click("shareLimits.clear");
      expect(view.container.textContent).toContain(i18n.t("shareLimits.clearing"));
      expect(mocks.shareSave).not.toHaveBeenCalled();
      await click("shareLimits.undo");
      expect(saveButton().disabled).toBe(true);
      await click("shareLimits.clear");
      await click("shareLimits.saveResume");
      expect(mocks.shareSave).toHaveBeenCalledOnce();
      expect(mocks.shareSave.mock.calls[0][0]).toMatchObject({ resume: true, shareUsageEdit: { action: "clear" } });
    } finally {
      await view.close();
    }
  });

  it("focuses expiry and omits resume when only one of two stops is fixed", async () => {
    const view = editorFixture();
    const bundle = fixture();
    stoppedShare(bundle, "2023-01-01T00:00:00Z");
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "expiry" });
      await vi.waitFor(() => expect(document.activeElement?.id).toBe("bundle-share-expiry"));
      expect(view.container.textContent).toContain(i18n.t("shareLimits.extendHint"));
      await act(async () => inputValue(view.container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!, "100000"));
      expect(view.container.textContent).not.toContain(i18n.t("shareLimits.raise"));
      await act(async () => saveButton().click());
      expect(mocks.shareSave).toHaveBeenCalledOnce();
      expect(mocks.shareSave.mock.calls[0][0]).not.toHaveProperty("resume");
      expect(mocks.shareSave.mock.calls[0][0]).not.toHaveProperty("shareUsageEdit");
    } finally {
      await view.close();
    }
  });

  function listedBundle(whole = false, affectedBuyers = whole ? 1 : 2) {
    const bundle = fixture();
    const share = normalizeShareRecord({
      id: "listed", bindings: { codex: bundle.id }, ownerEmail: "owner@example.com",
      status: "active", shareSlug: "listed", configRevision: 1,
      marketSale: {
        affectedBuyers,
        daily: { status: "active", canList: false, soldDailyUsd: 10, totalDailyUsd: 10, whole },
        token: { status: "active", canList: false, coefficientPpm: 1_000_000 },
        dailyUrl: "https://example.org/d", tokenUrl: "https://example.org/t",
      },
    })!;
    mocks.shares = [share];
    mocks.shareSave.mockResolvedValue({ ...share, configRevision: 2 });
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    return bundle;
  }

  function expectNoWrites() {
    expect(mocks.upsertBundle).not.toHaveBeenCalled();
    expect(mocks.applyBundleRebind).not.toHaveBeenCalled();
    expect(mocks.shareSave).not.toHaveBeenCalled();
  }

  const address = (container: Element) => container.querySelector<HTMLInputElement>("#bundle-share-subdomain")!;
  const generate = (container: Element) =>
    container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("server.auth.generateSubdomain")}"]`)!;

  it("stages Just me for now with the access summary and explains a market conflict", async () => {
    const view = editorFixture();
    const bundle = fixture();
    await i18n.changeLanguage("zh");
    mocks.realGrants = true;
    mocks.shares = [normalizeShareRecord({ id: "mine", bindings: { codex: bundle.id },
      status: "active", shareSlug: "my-share", configRevision: 1, personalOnly: true })!];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    mocks.shareSave.mockRejectedValue(new HttpResponseError("share_owner_only_in_market", 409,
      { code: "share_owner_only_in_market" }));
    try {
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-share");
      const toggle = view.container.querySelector<HTMLButtonElement>("#bundle-share-owner-only")!;
      expect(toggle?.getAttribute("aria-checked")).toBe("false");
      expect(view.container.querySelector('label[for="bundle-share-owner-only"]')?.textContent).toBe("先只给自己用");
      expect(document.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent)
        .toBe("打开后别人暂时不能调用，授权名单和额度都保留，关掉就恢复。");
      expect(saveButton().disabled).toBe(true);
      await act(async () => toggle.click());
      expect(saveButton().disabled).toBe(false);
      expect(view.container.querySelector("#bundle-nav-access")?.textContent).toContain("只给自己用");
      expect(view.container.textContent).toContain("现在只有你能用。关掉下面的开关后按这里的设置恢复。");
      expect(view.container.textContent).not.toContain(i18n.t("share.freeAccess.privateHint"));
      expect(view.container.textContent).not.toContain(i18n.t("share.userLimit.privateHint"));
      await act(async () => toggle.click());
      expect(saveButton().disabled).toBe(true);
      await act(async () => toggle.click());
      expectNoWrites();
      await act(async () => saveButton().click());
      expect(mocks.shareSave.mock.calls[0][0]).toMatchObject({ ownerOnly: true, personalOnly: false });
      expect(view.container.querySelector("#bundle-share-access-error")?.textContent)
        .toBe("正在市场出租或出售，不能打开，以免影响付费用户。");
      expect(view.container.textContent).not.toContain("share_owner_only_in_market");
    } finally { mocks.realGrants = false; await view.close(); await i18n.changeLanguage("en"); }
  });

  it("locks Just me for now for market grants or listings but allows turning it off", async () => {
    const view = editorFixture();
    try {
      const bundle = listedBundle(false, 0);
      const listed = mocks.shares![0];
      for (const extra of [
        { marketSale: listed.marketSale },
        { userGrants: { buyer: { manager: "routerShareMarket" } } },
        { userGrants: { buyer: { role: "token_market" } } },
        { marketSale: listed.marketSale, ownerOnly: true },
      ]) {
        mocks.shares = [normalizeShareRecord({ ...listed, marketSale: undefined, ...extra })!];
        await view.render(bundle);
        await openPanel(view.container, "#bundle-card-share");
        const toggle = view.container.querySelector<HTMLButtonElement>("#bundle-share-owner-only")!;
        expect(toggle?.disabled).toBe(!extra.ownerOnly);
        if (!extra.ownerOnly) expect(document.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent)
          .toBe(i18n.t("share.ownerOnly.market"));
      }
    } finally { await view.close(); }
  });

  it("summarizes Just me for now on the folded share card", async () => {
    const view = editorFixture();
    await i18n.changeLanguage("en");
    try {
      await view.create("family.custom_http");
      await openPanel(view.container, "#bundle-card-share");
      const toggle = view.container.querySelector<HTMLButtonElement>("#bundle-share-owner-only")!;
      expect(view.container.textContent).toContain("Just me for now");
      await act(async () => toggle.click());
      const card = view.container.querySelector<HTMLButtonElement>("#bundle-card-share")!;
      await act(async () => card.click());
      expect(card.textContent).toContain(i18n.t("share.ownerOnly.summary"));
      expect(card.textContent).not.toContain(i18n.t("providerEdit.private"));
    } finally { await view.close(); }
  });

  it("locks the saved address and generator and describes the paying buyer count", async () => {
    const view = editorFixture();
    try {
      await view.render(listedBundle(true));
      await openPanel(view.container, "#bundle-card-share");
      const input = address(view.container);
      expect(input.disabled).toBe(true);
      expect(generate(view.container).disabled).toBe(true);
      const note = document.getElementById(input.getAttribute("aria-describedby")!);
      expect(note?.textContent).toBe(i18n.t("providerBundle.shareAddressBuyers", { count: 1 }));
      expect(note).toBe(input.parentElement!.nextElementSibling);
      expectNoWrites();
    } finally { await view.close(); }
  });

  it("warns only while the saved address would change without paying buyers", async () => {
    const view = editorFixture();
    try {
      await view.render(listedBundle(false, 0));
      await openPanel(view.container, "#bundle-card-share");
      const input = address(view.container);
      const warning = i18n.t("providerBundle.shareAddressChange");
      expect(input.disabled).toBe(false);
      expect(generate(view.container).disabled).toBe(false);
      expect(view.container.textContent).not.toContain(warning);
      await act(async () => generate(view.container).click());
      expect(input.value).toBe("generated-demo");
      expect(input.parentElement!.nextElementSibling?.textContent).toBe(warning);
      for (const value of ["listed", "  listed  ", ""]) {
        await act(async () => inputValue(input, value));
        expect(view.container.textContent).not.toContain(warning);
      }
      expectNoWrites();
    } finally { await view.close(); }
  });

  it("lets an address edited before a buyer arrived be put back, then locks it", async () => {
    const view = editorFixture();
    try {
      await view.render(listedBundle(false, 0));
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(address(view.container), "next-address"));
      await view.render(listedBundle(false, 1), OWNER_SCOPE, {}, false);
      const input = address(view.container);
      expect(input.value).toBe("next-address");
      expect(input.disabled).toBe(false);
      expect(generate(view.container).disabled).toBe(true);
      expect(view.container.textContent).toContain(i18n.t("providerBundle.shareAddressBuyers", { count: 1 }));
      await act(async () => inputValue(input, "listed"));
      expect(input.disabled).toBe(true);
      expectNoWrites();
    } finally { await view.close(); }
  });

  it("does not warn when choosing the first address for a new share", async () => {
    const view = editorFixture();
    try {
      await view.render(fixture(), OWNER_SCOPE, { duplicate: true });
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(address(view.container), "first-address"));
      expect(view.container.textContent).not.toContain(i18n.t("providerBundle.shareAddressChange"));
      expect(address(view.container).hasAttribute("aria-describedby")).toBe(false);
    } finally { await view.close(); }
  });

  it("keeps the draft and shows a Router rental refusal below the address after saving the provider", async () => {
    const view = editorFixture();
    const bundle = listedBundle(false, 0);
    mocks.shareSave.mockRejectedValue(new HttpResponseError('{"tenants":1}', 409, {
      code: "SHARE_SUBDOMAIN_HAS_TENANTS", details: { tenants: 1 },
    }));
    try {
      await view.render(bundle);
      await act(async () => inputValue(view.container.querySelector("#bundle-field-name")!, "Renamed"));
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(address(view.container), "next-address"));
      await act(async () => saveButton().click());
      const input = address(view.container);
      const reason = i18n.t("providerBundle.shareAddressRented");
      const error = document.getElementById(input.getAttribute("aria-describedby")!);
      expect(mocks.upsertBundle).toHaveBeenCalledBefore(mocks.shareSave);
      expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({ subdomain: "next-address" }));
      expect(input.value).toBe("next-address");
      expect(error?.textContent).toBe(reason);
      expect(error).toBe(input.parentElement!.nextElementSibling);
      expect(view.container.textContent).not.toContain('{"tenants":1}');
      expect(mocks.toastError).toHaveBeenCalledWith(i18n.t("providerBundle.shareSaveFailed", { error: reason }));
      expect(mocks.onSaved).not.toHaveBeenCalled();
      await act(async () => inputValue(input, "listed"));
      expect(input.hasAttribute("aria-describedby")).toBe(false);
    } finally { await view.close(); }
  });

  it("includes the market confirmation and its placeholders in all four languages", () => {
    for (const language of ["en", "ja", "zh", "zh-TW"]) {
      const copy = i18n.getResource(language, "translation", "providerBundle.marketEdit");
      for (const field of ["pause", "choice", "upstream", "metered", "daily", "whole", "save"]) {
        expect(copy[field], language + "." + field).toBeTruthy();
      }
      expect(copy.buyers).toContain("{{count}}");
      for (const field of ["fixed", "filter", "disabled"]) expect(copy[field]).toContain("{{app}}");
      expect(copy.fixed).toContain("{{before}} → {{after}}");
    }
    const en = i18n.getFixedT("en");
    expect(en("providerBundle.marketEdit.buyers", { count: 1 })).toMatch(/^1 paying buyer is/);
    expect(en("providerBundle.marketEdit.buyers", { count: 2 })).toMatch(/^2 paying buyers are/);
  });

  const totalLimit = (container: Element) => container.querySelector<HTMLInputElement>("#bundle-share-token-limit")!;
  const tokens = (value: number) => formatShareTokens(value, i18n.language);

  it("counts a pending usage reset when warning buyers about a lower limit", async () => {
    const view = editorFixture();
    try {
      const bundle = listedBundle(false, 2);
      mocks.shares![0].tokensUsed = 810_703;
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(totalLimit(view.container), "800000"));
      await act(async () => Array.from(view.container.querySelectorAll("button"))
        .find(button => button.textContent === i18n.t("shareLimits.clear"))!.click());
      await act(async () => saveButton().click());
      const dialog = document.querySelector('[role="dialog"]')!.textContent;
      expect(dialog).toContain(i18n.t("providerBundle.marketEdit.remaining", { limit: tokens(800_000), used: "0", left: tokens(800_000) }));
      expect(mocks.shareSave).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("shows saved usage without paying buyers and saves without a warning", async () => {
    const view = editorFixture();
    try {
      const bundle = listedBundle(false, 0);
      mocks.shares![0].tokensUsed = 810_703;
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-share");
      const used = totalLimit(view.container).parentElement?.querySelector('[title="810,703"]');
      expect(used?.textContent).toBe(formatTokenAmount(810_703, i18n.language));
      await act(async () => inputValue(totalLimit(view.container), "800000"));
      await act(async () => saveButton().click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(mocks.shareSave).toHaveBeenCalledOnce();
    } finally { await view.close(); }
  });

  it("treats equality as an immediate stop, keeps the cancelled draft and writes only the Share", async () => {
    const view = editorFixture();
    try {
      const bundle = listedBundle();
      mocks.shares![0].tokensUsed = 810_703;
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(totalLimit(view.container), "810703"));
      await act(async () => saveButton().click());
      const dialog = document.querySelector('[role="dialog"]')!;
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.stopNow", {
        limit: tokens(810_703), used: tokens(810_703),
      }));
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.resume"));
      expectNoWrites();
      await act(async () => control("provider.unsavedChanges.keepEditing", dialog).click());
      expect(totalLimit(view.container).value).toBe("810703");
      expectNoWrites();
      await act(async () => saveButton().click());
      await act(async () => control("providerBundle.marketEdit.save").click());
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(mocks.applyBundleRebind).not.toHaveBeenCalled();
      expect(mocks.shareSave).toHaveBeenCalledOnce();
      expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({ tokenLimit: 810_703 }));
    } finally { await view.close(); }
  });

  it("combines a model change and remaining tokens in one confirmation before either write", async () => {
    const view = editorFixture();
    try {
      const bundle = listedBundle();
      mocks.shares![0].tokensUsed = 810_703;
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("single");
      await act(async () => inputValue(view.container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!, "large"));
      await openPanel(view.container, "#bundle-card-share");
      await act(async () => inputValue(totalLimit(view.container), "1000000"));
      await act(async () => saveButton().click());
      const dialogs = document.querySelectorAll('[role="dialog"]');
      expect(dialogs).toHaveLength(1);
      expect(dialogs[0].textContent).toContain(i18n.t("providerBundle.marketEdit.choice") + " → large");
      expect(dialogs[0].textContent).toContain(i18n.t("providerBundle.marketEdit.remaining", {
        limit: tokens(1_000_000), used: tokens(810_703), left: tokens(189_297),
      }));
      expect(dialogs[0].textContent).toContain(i18n.t("providerBundle.marketEdit.daily"));
      expect(dialogs[0].textContent).toContain(i18n.t("providerBundle.marketEdit.resume"));
      expectNoWrites();
      await act(async () => control("providerBundle.marketEdit.save").click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.shareSave).toHaveBeenCalledOnce();
    } finally { await view.close(); }
  });

  it("keeps the model draft on cancel and writes once only after buyer confirmation", async () => {
    const view = editorFixture();
    try {
      await view.render(listedBundle(), OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("single");
      const model = () => view.container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!;
      const name = "long-model".repeat(16);
      await act(async () => inputValue(model(), name));
      await act(async () => saveButton().click());
      const dialog = document.querySelector('[role="dialog"]')!;
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.buyers", { count: 2 }));
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.daily"));
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.choice") + " → " + name);
      expect(dialog.textContent).not.toContain(i18n.t("providerBundle.marketEdit.metered"));
      expectNoWrites();
      await act(async () => control("provider.unsavedChanges.keepEditing", dialog).click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(model().value).toBe(name);
      expect(view.cancel).not.toHaveBeenCalled();
      expectNoWrites();
      await act(async () => saveButton().click());
      await act(async () => control("providerBundle.marketEdit.save").click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.upsertBundle).toHaveBeenCalledWith(expect.objectContaining({ upstreamModel: name }));
      expect(mocks.shareSave).toHaveBeenCalledOnce();
      expect(mocks.upsertBundle).toHaveBeenCalledBefore(mocks.shareSave);
      expect(mocks.onSaved).toHaveBeenCalledOnce();
    } finally { await view.close(); }
  });

  it("combines a protocol preview, whole rental and metered sales in one confirmation", async () => {
    const view = editorFixture();
    const bundle = listedBundle(true);
    mocks.previewBundleRebind.mockImplementation(async (write: ProviderBundleWriteDraft) => ({
      shareIds: ["listed"], changes: [{
        app: "gemini", before: bundle.surfaces.gemini!.customBinding,
        after: write.surfaces.find((s) => s.app === "gemini")!.customBinding,
      }],
    }));
    mocks.applyBundleRebind.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle);
      const field = (id: string) => view.container.querySelector<HTMLInputElement>("#bundle-field-" + id)!;
      // Adding Gemini alongside Codex switches its automatic protocol to OpenAI Chat.
      await act(async () => view.container.querySelector<HTMLButtonElement>("#surface-gemini-enabled")!.click());
      await act(async () => inputValue(field("surfaceSecret"), "replacement"));
      await act(async () => inputValue(field("endpoint"), "https://other.example/v1"));
      await act(async () => saveButton().click());
      expect(mocks.validateBundleDraft).toHaveBeenCalledBefore(mocks.previewBundleRebind);
      expect(mocks.previewBundleRebind).toHaveBeenCalledOnce();
      expectNoWrites();
      const dialogs = document.querySelectorAll('[role="dialog"]');
      expect(dialogs).toHaveLength(1);
      const text = dialogs[0].textContent;
      expect(text).toContain(i18n.t("providerBundle.rebindShares", { count: 1 }));
      expect(text).toContain("Gemini Native");
      expect(text).toContain("OpenAI Chat Completions");
      for (const key of ["whole", "upstream", "metered"]) {
        expect(text).toContain(i18n.t("providerBundle.marketEdit." + key));
      }
      await act(async () => control("providerBundle.marketEdit.save").click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(mocks.applyBundleRebind).toHaveBeenCalledOnce();
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(mocks.shareSave).toHaveBeenCalledOnce();
    } finally { await view.close(); }
  });

  it.each([
    ["revision", "这个服务刚在别处改过，这次没有保存。请先复制你填的内容，再重新打开编辑。"],
    ["share", "分享刚在别处改过，这次没有保存分享设置。请先复制你填的内容，再重新打开编辑。"],
    ["offline", "连不上 Client，不确定有没有保存。你填的内容还在，请检查网络后重试。"],
    ["gateway", "连不上 Client，不确定有没有保存。你填的内容还在，请检查网络后重试。（HTTP 502）"],
    ["readback", "不确定有没有保存。你填的内容还在，请核对最新配置后重试。"],
  ])("preserves the draft and explains %s", async (cause, expected) => {
    const view = editorFixture();
    const bundle = fixture();
    const offline = new TypeError("Failed to fetch");
    await i18n.changeLanguage("zh");
    mocks.upsertBundle.mockRejectedValue(cause === "revision" || cause === "share"
      ? runtime.httpResponseError({ code: cause === "share" ? "tokenswitch_share_revision_conflict" : "tokenswitch_provider_revision_conflict" }, 409)
      : cause === "gateway" ? new HttpResponseError("private", 502) : offline);
    if (cause === "readback") mocks.getBundle.mockResolvedValue(bundle);
    else mocks.getBundle.mockRejectedValue(offline);
    try {
      await view.render(bundle);
      const name = view.container.querySelector<HTMLInputElement>("#bundle-field-name")!;
      await act(async () => inputValue(name, "Edited"));
      await act(async () => saveButton().click());
      expect(name.value).toBe("Edited");
      expect(mocks.toastError).toHaveBeenCalledWith(expected);
      expect(view.container.textContent).toContain(expected);
    } finally {
      await view.close();
      await i18n.changeLanguage("en");
    }
  });

  it.each([
    ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_REJECTED", 409, "Router 没有接受"],
    ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_UNAVAILABLE", 503, "无法获得 Router 的确认"],
    ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED", 409, "升级 Router"],
    ["share_market_contract_settings_protected", 409, "租约"],
    ["share_model_filter_sync_pending", 409, "正在同步"],
  ] as const)("keeps the list ready for retry after %s", async (code, status, expected) => {
    const view = editorFixture();
    const bundle = fixture();
    await i18n.changeLanguage("zh");
    mocks.upsertBundle.mockRejectedValueOnce(runtime.httpResponseError({ code, error: "raw rejection" }, status))
      .mockResolvedValueOnce({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      const input = view.container.querySelector<HTMLInputElement>("#bundle-field-modelPolicy")!;
      await act(async () => inputValue(input, "relay-model"));
      await act(async () => saveButton().click());
      expect(view.container.textContent).toContain("没有保存。");
      expect(view.container.textContent).toContain(expected);
      expect(view.container.textContent).not.toContain("raw rejection");
      expect(mocks.getBundle).not.toHaveBeenCalled();
      expect(input.value).toBe("relay-model");
      expect(saveButton().disabled).toBe(false);
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledTimes(2);
      expect(mocks.upsertBundle.mock.calls[1][0].requestFilter).toEqual({ mode: "allowlist", models: ["relay-model"] });
      expect(mocks.onSaved).toHaveBeenCalledOnce();
    } finally {
      await view.close();
      await i18n.changeLanguage("en");
    }
  });

  it("validates before warning and checks metered impact again after a failed save", async () => {
    const view = editorFixture();
    mocks.validateBundleDraft.mockRejectedValueOnce(new Error("Invalid draft"));
    mocks.upsertBundle.mockRejectedValueOnce(new HttpResponseError("Save failed", 400));
    try {
      await view.render(listedBundle());
      const key = () => view.container.querySelector<HTMLInputElement>("#bundle-field-surfaceSecret")!;
      await act(async () => control("providerEdit.replace").click());
      await act(async () => inputValue(key(), "replacement"));
      await act(async () => saveButton().click());
      expect(mocks.toastError).toHaveBeenCalledWith("Invalid draft");
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expectNoWrites();
      await act(async () => saveButton().click());
      const dialog = document.querySelector('[role="dialog"]')!;
      expect(dialog.textContent).toContain(i18n.t("providerBundle.marketEdit.pause"));
      expect(dialog.textContent).not.toContain(i18n.t("providerBundle.marketEdit.daily"));
      expectNoWrites();
      await act(async () => control("providerBundle.marketEdit.save").click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.shareSave).not.toHaveBeenCalled();
      await act(async () => inputValue(key(), "revised"));
      await act(async () => saveButton().click());
      expect(control("providerBundle.marketEdit.save")).toBeDefined();
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
    } finally { await view.close(); }
  });

  it("preserves the save sequence without confirmation for a listed name change", async () => {
    const view = editorFixture();
    try {
      await view.render(listedBundle());
      await act(async () => inputValue(view.container.querySelector("#bundle-field-name")!, "Renamed"));
      await act(async () => saveButton().click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(mocks.previewBundleRebind).not.toHaveBeenCalled();
      const sequence = [mocks.validateBundleDraft, mocks.upsertBundle, mocks.preflight, mocks.shareSave];
      sequence.forEach((request, index) => {
        expect(request).toHaveBeenCalledOnce();
        if (index) expect(sequence[index - 1]).toHaveBeenCalledBefore(request);
      });
    } finally { await view.close(); }
  });

  const relayResults = (apps: string[]) => ({
    probe: "models",
    results: apps.map((app) => ({
      app, outcome: "success", upstreamChecked: true, latencyMs: 1,
      models: [{ id: "relay-model", upstreamModel: "relay-model" }],
    })),
  });

  it("translates the fixed model hint and connection warnings in all four locales", () => {
    for (const language of ["zh", "zh-TW", "en", "ja"]) {
      for (const key of ["providerBundle.modelSingleHint", "providerSetup.fixModel",
        "providerSetup.needsModel", "providerSetup.someNeedModel",
        ...["claude", "codex", "gemini"].map((app) => "providerSetup.missingModels." + app)]) {
        expect(i18n.getResource(language, "translation", key)).toBeTruthy();
      }
    }
  });

  it("warns in the single API result and clears the warning on an empty recheck", async () => {
    const view = editorFixture();
    const empty = relayResults(["codex"]);
    empty.results[0].models = [];
    mocks.checkBundleDraft.mockResolvedValueOnce(relayResults(["codex"])).mockResolvedValueOnce(empty);
    try {
      await view.render(fixture());
      await act(async () => control("providerSetup.check").click());
      const warning = control("providerSetup.fixModel");
      expect(warning.closest('[role="status"]')?.textContent).toContain(i18n.t("providerSetup.missingModels.codex"));
      await act(async () => control("providerSetup.check").click());
      expect(control("providerSetup.fixModel")).toBeUndefined();
      await openPanel(view.container, "#bundle-card-surfaces");
      await chooseModel("single");
      const input = view.container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!;
      expect(input.value).toBe("");
      expect(input.placeholder).toBe(i18n.t("serverProviderForm.model.upstreamModel"));
      await act(async () => inputValue(input, "chosen-model"));
      await chooseModel("all");
      await chooseModel("single");
      expect(view.container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!.value).toBe("chosen-model");
    } finally {
      await view.close();
    }
  });

  it.each([390, 1360])("wraps warnings and focuses only the chosen fixed model at %i px", async (width) => {
    vi.stubGlobal("innerWidth", width);
    const view = editorFixture();
    const { container } = view;
    const apps = ["claude", "codex", "gemini"];
    mocks.checkBundleDraft.mockResolvedValue(relayResults(apps));
    mocks.upsertBundle.mockResolvedValue(fixture());
    const save = () => act(async () => control("bundleActions.saveConnect").click());
    try {
      await view.create("family.custom_http");
      await act(async () => {
        inputValue(container.querySelector("#bundle-field-endpoint")!, "https://relay.example/v1");
      });
      await act(async () => {
        inputValue(container.querySelector("#bundle-field-surfaceSecret")!, "fixture");
      });
      await act(async () => control("providerSetup.check").click());
      const summary = container.querySelector('[role="status"].rounded-md > p')!;
      expect(summary.textContent).toBe(i18n.t("providerSetup.needsModel", { total: 3, missing: 3 }));
      expect(summary.className).toContain("text-amber");
      const buttons = Array.from(container.querySelectorAll("button")).filter((b) => b.textContent === i18n.t("providerSetup.fixModel"));
      expect(buttons).toHaveLength(3);
      buttons.forEach((button, index) => {
        expect(button.parentElement?.textContent).toContain(i18n.t("providerSetup.missingModels." + apps[index]));
        expect(button.parentElement?.classList.contains("flex-wrap")).toBe(true);
        expect(button.classList.contains("whitespace-normal")).toBe(true);
        expect(button.classList.contains("max-w-full")).toBe(true);
      });
      await act(async () => buttons[1].click());
      const input = container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel-codex")!;
      await vi.waitFor(() => expect(document.activeElement?.id).toBe("bundle-field-upstreamModel-codex"));
      expect(input.value).toBe("");
      expect(input.placeholder).toBe(i18n.t("serverProviderForm.model.upstreamModel"));
      expect(container.textContent).toContain(i18n.t("providerBundle.modelSingleHint"));
      control("bundleActions.saveConnect").focus();
      await save();
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(input.getAttribute("aria-invalid")).toBe("true");
      await vi.waitFor(() => expect(document.activeElement?.id).toBe(input.id));
      await act(async () => inputValue(input, "missing"));
      expect(summary.textContent).toBe(i18n.t("providerSetup.needsModel", { total: 3, missing: 3 }));
      expect(summary.className).toContain("text-amber");
      const choose = input.parentElement!.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!;
      expect(choose.isConnected).toBe(true);
      expect(choose.disabled).toBe(false);
      await act(async () => choose.click());
      const option = document.querySelector<HTMLButtonElement>('button[role="option"]')!;
      await act(async () => option.click());
      expect(input.value).toBe("relay-model");
      await save();
      const write = mocks.upsertBundle.mock.calls[0][0] as ProviderBundleWriteDraft;
      expect(write.surfaces.map((s) => s.modelPolicy)).toEqual(["passthrough", "single", "passthrough"]);
      expect(write.surfaceTestModels).toEqual({ claude: "relay-model", codex: "relay-model", gemini: "relay-model" });
    } finally {
      await view.close();
      vi.unstubAllGlobals();
    }
  });

  it.each(["unverified", "missing"])("keeps %s account guidance and opens the affected service", async cause => {
    if (cause === "unverified") history.replaceState(null, "", "/");
    const bundle = claudeAccountBundle();
    mocks.getBundles.mockResolvedValue([bundle]);
    if (cause === "missing") {
      mocks.accounts = [];
      mocks.preflight.mockResolvedValue({ canShare: false, reason: "source_unverifiable" });
    } else {
      mocks.shareSave.mockRejectedValue(new HttpResponseError(i18n.t("operationError.unverified"), 422, {
        code: "tokenswitch_subscription_identity_unverified",
      }));
    }
    const message = i18n.t(cause === "missing" ? "operationError.missingAccount" : "operationError.unverified");
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}><Bundles /></QueryClientProvider>));
      await vi.waitFor(() => expect(control("connection.connect", container)).toBeTruthy());
      await act(async () => control("connection.connect", container).click());
      expect(container.querySelector('article [role="alert"]')?.textContent).toContain(message);
      expect.soft(mocks.toastError).not.toHaveBeenCalled();
      await act(async () => control("operationError.editAccount", container).click());
      if (cause === "unverified") expect(new URLSearchParams(location.search).get("editBundle")).toBe(bundle.id);
      const account = container.querySelector("#bundle-field-account")!;
      expect(account).toBeTruthy();
      const reason = Array.from(container.querySelectorAll('[role="alert"]')).find(node => node.textContent === message);
      expect(reason?.compareDocumentPosition(account)! & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("allows explicit reselection after the same account ID changes identity", async () => {
    const view = editorFixture();
    const bundle = claudeAccountBundle();
    mocks.accounts[0].authIdentityGeneration = 4;
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "repair" });
      const action = view.container.querySelector<HTMLButtonElement>("#bundle-field-account button[data-reselect]");
      expect(action).toBeTruthy();
      await act(async () => action!.click());
      expect(view.container.querySelector("button[data-reselect]")).toBeNull();
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  function claudeAccountBundle() {
    const family = familyById("family.claude_oauth")!;
    const bundle = fixture();
    bundle.familyId = family.familyId;
    bundle.enabledApps = family.surfaces.map(({ app }) => app);
    bundle.surfaces = Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
      app, profileId, revision: bundle.revision, providerType: "claude_oauth", providerTypeId: "claude_oauth",
      provider: { id: bundle.id, name: family.label, settingsConfig: {},
        meta: { providerType: "claude_oauth", authBinding: { source: "managed_account",
          authProvider: "claude_oauth", accountId: "claude-a", authIdentityGeneration: 3 } } },
      identity: { status: "bound" }, credentialConfigured: false, credentialSlots: [],
    }]));
    mocks.accounts = [{ provider: "claude_oauth", id: "claude-a", login: "test@example.org",
      email: "test@example.org", authIdentityGeneration: 3 } as ManagedAuthAccount];
    return bundle;
  }

  it.each(["ready", "blocked", "needsLimit", "stale"])("rechecks %s Claude resets before confirmation and never retries a claim", async (initialState) => {
    const view = editorFixture();
    const bundle = claudeAccountBundle();
    let canUse = false;
    const invoke = vi.spyOn(runtime, "invokeCommand").mockImplementation(async (name, args) => {
      if (name === "claude_limit_reset_status") {
        const state = !args?.force ? initialState : canUse ? "ready" : "blocked";
        return {
          status: { eligible: true, atLimit: false, fetchedAtMs: Date.now(), stale: state === "stale",
            grants: [{ kind: "other", resetsLeft: 1, state,
              blockedReason: args?.force && !canUse ? "notUsable" : undefined,
              clears: ["five_hour", "seven_day", "seven_day_overage_included"],
              percentUsed: { five_hour: 0, seven_day: 99 } }] },
          confirmationToken: canUse && args?.force && args?.prepare ? "one-use" : undefined,
        };
      }
      if (name === "claude_limit_reset_consume") throw new Error("lost response");
      if (name === "get_claude_limit_reset_operation") return { outcome: "unknown" };
      if (name === "list_claude_limit_reset_operations") return { operations: [] };
      return {};
    });
    const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)); });
    const posts = () => invoke.mock.calls.filter(([name]) => name === "claude_limit_reset_consume");
    try {
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-account-ops");
      await settle();
      expect(view.container.textContent).toContain(i18n.t("claudeReset.remaining"));
      expect(view.container.textContent).toContain("99%");
      expect(control("claudeReset.use", view.container).disabled).toBe(false);
      expect(posts()).toHaveLength(0);
      await act(async () => control("claudeReset.use", view.container).click());
      await settle();
      expect(invoke).toHaveBeenCalledWith("claude_limit_reset_status", expect.objectContaining({
        force: true, prepare: true, accountId: "claude-a",
      }), { cache: "no-store" });
      expect(view.container.textContent).toContain(i18n.t("claudeReset.notUsable"));
      expect(view.container.textContent).toContain(i18n.t("claudeReset.notReady"));
      expect(document.body.textContent).not.toContain(i18n.t("claudeReset.irreversible"));
      expect(posts()).toHaveLength(0);
      canUse = true;
      await act(async () => control("claudeReset.use", view.container).click());
      await settle();
      expect(document.body.textContent).toContain(i18n.t("claudeReset.irreversible"));
      expect(posts()).toHaveLength(0);
      const dialog = document.querySelector('[role="dialog"]')!;
      await act(async () => control("claudeReset.use", dialog).click());
      await settle();
      expect(posts()).toHaveLength(1);
      expect(posts()[0][1]).toMatchObject({ accountId: "claude-a", authIdentityGeneration: 3, confirmationToken: "one-use" });
      const lookup = invoke.mock.calls.find(([name]) => name === "get_claude_limit_reset_operation");
      expect(lookup?.[1]?.operationId).toEqual(posts()[0][1]?.operationId);
      expect(lookup?.[1]).not.toHaveProperty("confirmationToken");
      expect(view.container.textContent).toContain(i18n.t("claudeReset.unknown"));
      mocks.accounts[0].limitResetsSupported = false;
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-account-ops");
      expect(view.container.textContent).toContain(i18n.t("claudeReset.unsupported"));
      expect(control("claudeReset.use", view.container)).toBeUndefined();
    } finally {
      await view.close();
      invoke.mockRestore();
    }
  });

  function codexBundle(singleApp: boolean, imageOption?: boolean) {
    const family = familyById("family.openai_oauth")!;
    const bundle = fixture();
    bundle.familyId = family.familyId;
    bundle.enabledApps = singleApp ? ["codex"] : family.surfaces.map(({ app }) => app);
    bundle.surfaces = Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
      app, profileId, revision: 1, providerType: "codex_oauth", providerTypeId: "codex_oauth",
      provider: { id: bundle.id, name: family.label, settingsConfig: {},
        meta: { providerType: "codex_oauth", codexImageGenerationEnabled: bundle.enabledApps.includes(app) ? imageOption : undefined,
          codexWebsocketEnabled: singleApp && app === "codex" ? false : undefined,
          authBinding: { source: "managed_account", authProvider: "codex_oauth", accountId: "openai-account" } } },
      identity: { status: "bound" }, credentialConfigured: false, credentialSlots: [],
    }]));
    return bundle;
  }

  it("renames a preset with expired login without rewriting settings or sharing", async () => {
    const view = editorFixture();
    const bundle = { ...codexBundle(true), name: "My subscription" };
    const usageKey = ["usage", "request", "previous"];
    const healthKey = ["share", "health"];
    view.client.setQueryData(healthKey, { shares: [{ id: "share", name: bundle.name }] });
    view.client.setQueryData(usageKey, { data: { bundleId: bundle.id, providerName: bundle.name } });
    mocks.accounts = [{ id: "openai-account", provider: "codex_oauth", requiresReauthorization: true } as ManagedAuthAccount];
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Second", revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { bundles: [bundle, { ...bundle, id: "other", name: "Second" }] });
      const field = view.container.querySelector<HTMLInputElement>("#bundle-field-name")!;
      const title = () => view.container.querySelector("#bundle-title")?.textContent;
      expect(field?.value).toBe(bundle.name);
      expect(field.maxLength).toBe(60);
      expect(title()).toBe(bundle.name);
      expect(view.container.textContent).toContain(i18n.t("providerBundle.privateName", { brand: "OpenAI OAuth" }));
      const warning = i18n.t("providerBundle.sameName");
      expect(view.container.textContent).not.toContain(warning);
      await act(async () => inputValue(field, "   "));
      await act(async () => control("common.save", view.container).click());
      expect(field.getAttribute("aria-invalid")).toBe("true");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      await act(async () => inputValue(field, " Second "));
      expect(title()).toBe("Second");
      expect(view.container.textContent).toContain(warning);
      await act(async () => control("common.save", view.container).click());
      expect(mocks.upsertBundle).toHaveBeenCalledWith({ id: bundle.id, expectedRevision: 1, name: "Second" });
      expect(view.client.getQueryState(usageKey)?.isInvalidated).toBe(true);
      expect(view.client.getQueryState(healthKey)?.isInvalidated).toBe(true);
      expect(mocks.shareSave).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("numbers custom copies and explains public names only in the owner workspace", async () => {
    const view = editorFixture();
    const bundle = fixture();
    try {
      await view.render(bundle, OWNER_SCOPE, { duplicate: true, bundles: [bundle] });
      expect(view.container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Custom 2");
      expect(view.container.textContent).toContain(i18n.t("providerBundle.publicName"));
      await view.render(bundle, { role: "tenant", leaseId: "lease", commands: null });
      expect(view.container.textContent).not.toContain(i18n.t("providerBundle.publicName"));
    } finally {
      await view.close();
    }
  });

  it("changes the connection dot and active Codex badge together when login expires and recovers", async () => {
    const view = editorFixture();
    const bundle = codexBundle(true);
    const product = "codex_oauth";
    const account = { id: "openai-account", provider: product, login: "Original", authIdentityGeneration: 1 } as ManagedAuthAccount;
    view.client.setQueryData(["account-capabilities"], [{
      providerType: product, inferenceBindingSupported: true, credentialOwnership: "managed_account",
      deprecatedForInference: false, supportsStartLogin: true, supportsImport: true,
    }]);
    view.client.setQueryData(["managed-auth-status", product], {
      accounts: [account], authenticated: true, default_account_id: account.id,
    });
    try {
      for (const expired of [true, false]) {
        mocks.accounts = [{ ...account, requiresReauthorization: expired }];
        await view.render(bundle, OWNER_SCOPE, {}, false);
        const dot = view.container.querySelector("#bundle-nav-connection .rounded-full");
        expect(dot?.classList.contains(expired ? "bg-warning" : "bg-success")).toBe(true);
        const connection = view.container.querySelector("section[aria-labelledby=bundle-card-connection]")!;
        const active = i18n.t("codexOauth.activeAccountBadge", { login: account.login });
        expect(connection.textContent).toContain(expired ? i18n.t("accountRepair.invalid") : active);
        expect(connection.textContent).not.toContain(expired ? active : i18n.t("accountRepair.invalid"));
        expect(connection.querySelector(".bg-green-700") !== null).toBe(!expired);
        const add = Array.from(connection.querySelectorAll("button"))
          .find(button => button.textContent === i18n.t("codexOauth.addDeviceAccount"));
        expect(add?.classList.contains("border-input")).toBe(true);
      }
    } finally { await view.close(); }
  });

  it.each([
    { imageOption: undefined, singleApp: false },
    { imageOption: false, singleApp: false },
    { imageOption: false, singleApp: true },
  ])("counts OpenAI OAuth switches once for enabled apps ($imageOption, $singleApp)", async ({ imageOption, singleApp }) => {
    const view = editorFixture();
    const bundle = codexBundle(singleApp, imageOption);
    try {
      await view.render(bundle);
      await visitSection(view.container, "advanced");
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      expect(ops.textContent).toContain(i18n.t("providerBundle.cardAccountOps"));
      expect(ops.textContent).toContain(i18n.t("providerBundle.cardAccountOpsSummary"));
      expect(ops.textContent).not.toContain(i18n.t("workBuddyCheckin.auto"));
      const features = view.container.querySelector<HTMLButtonElement>("#bundle-card-features")!;
      expect(features.textContent).toContain(i18n.t("providerBundle.cardFeatures"));
      expect(features.textContent).toContain(singleApp
        ? i18n.t("providerBundle.featuresAllOff")
        : i18n.t("providerBundle.featuresEnabledCount", { count: imageOption === false ? 1 : 3 }));
      await openPanel(view.container, "#bundle-card-features");
      const content = document.getElementById(features.getAttribute("aria-controls")!)!;
      expect(content.textContent).not.toContain(i18n.t("workBuddyCheckin.auto"));
      const images = content.querySelector<HTMLButtonElement>('[role="switch"][id$="-codexImagesApiEnabled"]')!;
      expect(images.getAttribute("aria-checked")).toBe(String(imageOption ?? true));
      if (imageOption === false) await act(async () => images.click());
      const chat = content.querySelector<HTMLSelectElement>('select[id$="-chat-mode"]')!;
      expect(chat.value).toBe(imageOption === false ? "disabled" : "auto");
      const tier = content.querySelector<HTMLSelectElement>('select[id$="-tier"]')!;
      expect(tier.value).toBe("standard");
      expect(document.getElementById(tier.getAttribute("aria-describedby")!)?.textContent)
        .toBe(i18n.t("codexOauth.serviceTierDescription"));
      const method = content.querySelector<HTMLSelectElement>('select[id$="-image-transport"]')!;
      expect(method.value).toBe("responses");
      await act(async () => {
        method.value = "images";
        method.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(content.querySelector('input[id$="-image-model"]')).toBeNull();
      const changeChat = (value: string) => act(async () => {
        chat.value = value;
        chat.dispatchEvent(new Event("change", { bubbles: true }));
      });
      await changeChat("auto");
      await act(async () => images.click());
      expect(chat.value).toBe("auto");
      expect(content.querySelector('select[id$="-image-transport"]')).toBeNull();
      expect(content.textContent).toContain(i18n.t("codexOauth.probe_chat"));
      await changeChat("disabled");
      const websocket = content.querySelector<HTMLButtonElement>('[role="switch"][id$="-codexWebsocketEnabled"]')!;
      expect(websocket.getAttribute("aria-checked")).toBe(String(!singleApp));
      const upstream = content.querySelector<HTMLButtonElement>('[role="switch"][id$="-codexUpstreamWebsocketEnabled"]')!;
      expect(upstream.getAttribute("aria-checked")).toBe("false");
      expect(upstream.disabled).toBe(singleApp);
      if (!singleApp) {
        await act(async () => upstream.click());
        expect(upstream.getAttribute("aria-checked")).toBe("true");
        await act(async () => websocket.click());
        expect(upstream.disabled).toBe(true);
        await act(async () => websocket.click());
        expect(upstream.getAttribute("aria-checked")).toBe("true");
        await act(async () => websocket.click());
      }
      expect(websocket.getAttribute("aria-checked")).toBe("false");
      await act(async () => features.click());
      expect(features.textContent).toContain(i18n.t("providerBundle.featuresAllOff"));
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("allows direct save from configuration with optional owner-only access settings", async () => {
    const view = editorFixture();
    try {
      await view.render(fixture(), OWNER_SCOPE, { duplicate: true });
      expect(control("bundleActions.saveConnect")).toBeDefined();
      expect(view.container.textContent).toContain(i18n.t("bundleActions.personalHint"));
      expect(view.container.querySelector("#bundle-card-share")).toBeNull();
      await openPanel(view.container, "#bundle-card-share");
      expect(view.container.querySelector("#bundle-share-enabled")).toBeNull();
      expect(view.container.querySelector("#bundle-public")).toBeNull();
      expect(mocks.shareSave).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("goes straight to the connection, keeps the draft while browsing types, and confirms a deliberate switch", async () => {
    const view = editorFixture();
    const { container } = view;
    const pick = (label: string) =>
      act(async () => Array.from(container.querySelectorAll<HTMLButtonElement>("button[aria-pressed]"))
        .find((b) => b.textContent?.includes(label))!.click());
    const picked = () => Array.from(container.querySelectorAll('#bundle-section-family [role="group"] [aria-pressed="true"]'));
    const notes = () => container.querySelector<HTMLTextAreaElement>("#bundle-field-notes");
    try {
      await view.create();
      expect(picked()).toHaveLength(0);
      expect(container.querySelector("#bundle-title")?.textContent).toBe(i18n.t("providerBundle.create"));
      expect(control("bundleActions.saveConnect")).toBeUndefined();
      await pick(i18n.t("providerEdit.bailianGlobal"));
      expect(container.querySelector("#bundle-section-family")).toBeNull();
      await openPanel(container, "#bundle-card-identity");
      await act(async () => inputValue(notes()!, "keep this"));
      await act(async () => inputValue(container.querySelector("#bundle-field-name")!, "Work"));
      await act(async () => control("providerSetup.changeType").click());
      expect(picked()).toHaveLength(1);
      const search = container.querySelector<HTMLInputElement>("#bundle-section-family input")!;
      await act(async () => inputValue(search, "no such provider"));
      await act(async () => control("providerEdit.clearFilters").click());
      await act(async () => inputValue(search, "百炼"));
      for (const region of ["bailianCn", "bailianGlobal"])
        expect(container.textContent).toContain(i18n.t("providerEdit." + region));
      // Another type asks first; declining keeps everything.
      await pick(i18n.t("providerEdit.bailianCn"));
      await act(async () => control("provider.unsavedChanges.keepEditing").click());
      await pick(i18n.t("providerEdit.bailianGlobal"));
      expect(notes()?.value).toBe("keep this");
      await act(async () => control("providerSetup.changeType").click());
      await pick(i18n.t("providerEdit.bailianCn"));
      await act(async () => control("providerEdit.switchConfirm").click());
      await openPanel(container, "#bundle-card-identity");
      expect(notes()?.value).toBe("");
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Work");
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("says which key a plan takes, warns about a pay-as-you-go key and sends unknown services to Custom", async () => {
    const view = editorFixture();
    const { container } = view;
    try {
      await view.create();
      expect(container.textContent).toContain(i18n.t("providerGuide.experimentalNote"));
      const search = container.querySelector<HTMLInputElement>("#bundle-section-family input")!;
      await act(async () => inputValue(search, "百炼 国内站"));
      const cards = container.querySelectorAll<HTMLButtonElement>('#bundle-section-family [role="group"] button');
      expect(cards).toHaveLength(1);
      expect(cards[0].textContent).toContain(i18n.t("providerGuide.plan.bailianCn"));
      await act(async () => cards[0].click());
      expect(container.textContent).toContain(i18n.t("providerGuide.key.bailianCn"));
      expect(container.textContent).toContain(i18n.t("providerGuide.experimentalForm"));
      expect(Array.from(container.querySelectorAll("a")).find((a) => a.textContent === i18n.t("providerGuide.getKey"))?.href)
        .toBe("https://bailian.console.aliyun.com/cn-beijing/subscription/coding-plan");
      const key = container.querySelector<HTMLInputElement>('[id^="bundle-field-credential"]')!;
      const warning = i18n.t("providerGuide.wrongKey", { prefix: "sk-sp-" });
      await act(async () => inputValue(key, "sk-paygo"));
      expect(container.textContent).toContain(warning);
      expect(control("bundleActions.saveConnect")?.hasAttribute("disabled")).toBe(false);
      await act(async () => inputValue(key, "sk-sp-plan"));
      expect(container.textContent).not.toContain(warning);
      await act(async () => inputValue(key, ""));
      await act(async () => control("providerSetup.changeType").click());
      await act(async () => inputValue(container.querySelector<HTMLInputElement>("#bundle-section-family input")!, "硅基流动"));
      await act(async () => control("providerGuide.useCustom").click());
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Custom");
    } finally {
      await view.close();
    }
  });

  it("saves a Volcengine plan without account keys and names the missing half of a pair", async () => {
    const view = editorFixture();
    const { container } = view;
    try {
      await view.create();
      await act(async () => inputValue(container.querySelector<HTMLInputElement>("#bundle-section-family input")!, "火山"));
      await act(async () => container.querySelector<HTMLButtonElement>('#bundle-section-family [role="group"] button')!.click());
      const field = (slot: string) => container.querySelector<HTMLInputElement>(`[id="bundle-field-credential--settingsConfig-${slot}"]`)!;
      const group = Array.from(container.querySelectorAll("legend"))
        .find((legend) => legend.textContent === i18n.t("providerGuide.usageKey.title"))!.parentElement!;
      for (const key of ["title", "optional", "safety"]) expect(group.textContent).toContain(i18n.t("providerGuide.usageKey." + key));
      expect(group.contains(field("env-VOLC_ACCESS_KEY_ID")) && group.contains(field("env-VOLC_SECRET_ACCESS_KEY"))).toBe(true);
      expect(group.contains(field("apiKey"))).toBe(false);
      const checkButtons = Array.from(container.querySelectorAll("button"))
        .filter((button) => button.textContent === i18n.t("providerSetup.check"));
      expect(checkButtons).toHaveLength(1);
      expect(group.contains(checkButtons[0]!)).toBe(false);
      await act(async () => inputValue(field("apiKey"), "plan-key"));
      await act(async () => inputValue(field("env-VOLC_ACCESS_KEY_ID"), "ak"));
      await act(async () => control("bundleActions.saveConnect").click());
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(field("env-VOLC_SECRET_ACCESS_KEY").getAttribute("aria-invalid")).toBe("true");
      expect(container.textContent).toContain(i18n.t("providerBundle.validation.usageKeyIncomplete"));
      await act(async () => inputValue(field("env-VOLC_ACCESS_KEY_ID"), ""));
      await act(async () => control("bundleActions.saveConnect").click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.upsertBundle.mock.calls[0][0].credentialPatches)
        .toEqual({ "/settingsConfig/apiKey": { action: "replace", value: "plan-key" } });
    } finally {
      await view.close();
    }
  });

  it("reveals one AWS credential on demand, discards late results and undoes optional clearing", async () => {
    const view = editorFixture();
    const { container } = view;
    const bundle = fixture();
    Object.assign(bundle, {
      familyId: "family.aws_bedrock_aksk",
      name: "AWS Bedrock AK/SK",
      supportedApps: ["claude"],
      enabledApps: ["claude"],
      testApp: "claude",
      credentialSlots: ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN"].map(
        (key) => "/settingsConfig/env/" + key,
      ),
    });
    const claude = bundle.surfaces.claude!;
    bundle.surfaces = { claude };
    Object.assign(claude, {
      profileId: "claude.aws_bedrock_aksk",
      providerType: "aws_bedrock_aksk",
      providerTypeId: "aws_bedrock_aksk",
      credentialSlots: bundle.credentialSlots,
      credentialConfigured: true,
      customBinding: undefined,
    });
    claude.provider.settingsConfig = {
      env: { AWS_REGION: "us-east-1" },
      modelMapping: { mode: "passthrough" },
    };
    let finish!: (value: string) => void;
    mocks.getCredential
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      )
      .mockResolvedValue("visible-key");
    try {
      await view.render(bundle);
      await openPanel(container, "#bundle-card-connection");
      const fields = () =>
        Array.from(container.querySelectorAll<HTMLInputElement>('input[id^="bundle-field-credential-"]'));
      expect(new Set(fields().map((field) => field.id)).size).toBe(3);
      expect(mocks.getCredential).not.toHaveBeenCalled();
      await act(async () => control("common.show", container).click());
      expect(mocks.getCredential).toHaveBeenCalledTimes(1);
      expect(mocks.getCredential.mock.calls[0].slice(0, 2)).toEqual(["claude", bundle.id]);
      await visitSection(container, "models");
      await act(async () => finish("late-secret"));
      await openPanel(container, "#bundle-card-connection");
      expect(fields().map((input) => input.value)).not.toContain("late-secret");
      await act(async () => control("common.show", container).click());
      expect(fields().map((input) => input.value)).toContain("visible-key");
      await visitSection(container, "health");
      await visitSection(container, "connection");
      expect(fields().map((input) => input.value)).not.toContain("visible-key");
      await act(async () => control("common.show", container).click());
      expect(fields().map((input) => input.value)).toContain("visible-key");
      await act(async () => control("common.hide", container).click());
      expect(fields().map((input) => input.value)).not.toContain("visible-key");
      await act(async () => control("providerEdit.clear", container).click());
      expect(saveButton().disabled).toBe(false);
      await act(async () => control("providerEdit.undoClear", container).click());
      expect(saveButton().disabled).toBe(true);
      expect(JSON.stringify(localStorage)).not.toContain("visible-key");
    } finally {
      await view.close();
    }
  });

  it("checks an active Share before any Provider or Share write and clears the local error on correction", async () => {
    const view = editorFixture(),
      bundle = fixture();
    const { container } = view;
    mocks.shares = [
      {
        id: "existing",
        bindings: { codex: bundle.id },
        status: "active",
        ownerEmail: "owner@example.com",
        parallelLimit: 3,
        tokenLimit: -1,
        shareSlug: "demo-test",
        configRevision: 3,
      } as ShareRecord,
    ];
    try {
      await view.render(bundle);
      await act(async () =>
        inputValue(container.querySelector<HTMLInputElement>("#bundle-field-name")!, "New name"),
      );
      await openPanel(container, "#bundle-card-share");
      const parallel = container.querySelector<HTMLInputElement>("#bundle-share-parallel-limit")!;
      await act(async () => inputValue(parallel, "-2"));
      expect(container.querySelector("#bundle-share-enabled")).toBeNull();
      expect(parallel.isConnected).toBe(true);
      await act(async () => saveButton().click());
      expect(container.querySelector('[role="alert"]')?.textContent).toContain(
        i18n.t("provider.share.limitInvalid"),
      );
      expect(mocks.validateBundleDraft).not.toHaveBeenCalled();
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      expect(mocks.shareSave).not.toHaveBeenCalled();
      await act(async () => inputValue(parallel, "7"));
      expect(container.querySelector('[role="alert"]')).toBeNull();
      mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "New name", revision: 2 });
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.shareSave).toHaveBeenCalledWith(
        expect.objectContaining({ enabled: true, parallelLimit: 7, expectedConfigRevision: 3 }),
      );
    } finally {
      await view.close();
    }
  });

  it("keeps a pending save alive on Back and returns to the saved list once", async () => {
    history.replaceState(null, "", "/");
    const bundle = fixture();
    const saved = { ...bundle, name: "Updated", revision: 2 };
    mocks.getBundles.mockResolvedValue([bundle]);
    let finish!: (result: ProviderBundleView) => void;
    mocks.upsertBundle.mockImplementation(() => new Promise(resolve => { finish = resolve; }));
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const changed = () => new Promise(resolve => window.addEventListener("popstate", resolve, { once: true }));
    try {
      await act(async () => root.render(<QueryClientProvider client={client}><Bundles /></QueryClientProvider>));
      await vi.waitFor(() => expect(control("common.edit", container)).toBeTruthy());
      await act(async () => control("common.edit", container).click());
      expect(new URLSearchParams(location.search).get("editBundle")).toBe(bundle.id);
      await act(async () => container.querySelector<HTMLButtonElement>("#bundle-nav-connection")!.click());
      const field = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
      await act(async () => inputValue(field, saved.name));
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      await act(async () => {
        history.back();
        await changed();
        await changed();
      });
      expect(field.isConnected).toBe(true);
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      mocks.getBundles.mockResolvedValue([saved]);
      await act(async () => { finish(saved); await changed(); });
      expect(location.search).toBe("");
      expect(container.querySelector("article")?.textContent).toContain(saved.name);
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("leaves legacy providers without access unchanged on unrelated edits", async () => {
    const view = editorFixture(),
      bundle = fixture();
    const { container } = view;
    mocks.upsertBundle.mockResolvedValue({ ...bundle, name: "Updated", revision: 2 });
    try {
      await view.render(bundle);
      await act(async () =>
        inputValue(container.querySelector<HTMLInputElement>("#bundle-field-name")!, "Updated"),
      );
      expect(container.querySelector("#bundle-share-enabled")).toBeNull();
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledOnce();
      expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({ enabled: false }));
      expect(mocks.shareSave.mock.calls[0][0].parallelLimit).not.toBe(-2);
      expect(mocks.preflight).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("keeps the saved runtime out of the editable fields and copies it without changing the draft", async () => {
    const view = editorFixture();
    const bundle = fixture();
    setRuntime(bundle.surfaces.codex!, bundle.id);
    const writeText = vi.fn().mockResolvedValue(undefined);
    const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    try {
      await view.render(bundle);
      await openPanel(view.container, "#bundle-card-surfaces");
      const info = view.container.querySelector<HTMLButtonElement>(
        `button[aria-label="Codex API · ${i18n.t("providerBundle.savedRuntime")}"]`,
      )!;
      expect(info.getAttribute("aria-expanded")).toBe("false");
      expect(view.container.querySelector("#bundle-interface-codex")?.tagName).toBe("BUTTON");
      await act(async () => info.click());
      const panel = document.querySelector<HTMLElement>("[data-policy-detail]")!;
      expect(panel.textContent).toContain("http.openai_responses");
      expect(panel.textContent).not.toContain("AWS Region");
      await act(async () => panel.querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
      const json = JSON.stringify(bundle.surfaces.codex!.runtime, null, 2);
      expect(panel.querySelector("pre")?.textContent).toBe(json);
      await act(async () => panel.querySelector<HTMLButtonElement>('button[title]')!.click());
      expect(writeText).toHaveBeenCalledWith(json);
      expect(saveButton().disabled).toBe(true);
    } finally {
      if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
      await view.close();
    }
  });

  it.each([
    { familyId: "family.openrouter", globalSeconds: 300, expected: "300" },
    { familyId: "family.openrouter", globalSeconds: 90, expected: "90" },
    { familyId: "family.opencode_zen", globalSeconds: 300, expected: "120" },
    { familyId: "family.opencode_zen", globalSeconds: 90, expected: "90" },
  ])("shows the $familyId first-byte placeholder for a $globalSeconds s global timeout", async ({ familyId, globalSeconds, expected }) => {
    mocks.streamFirstByteTimeoutSeconds = globalSeconds;
    const view = editorFixture();
    try {
      await view.create(familyId);
      await openPanel(view.container, "#bundle-card-transport");
      const field = view.container.querySelector<HTMLInputElement>("#provider-bundle-streamFirstByteTimeoutSeconds")!;
      expect(field.placeholder).toBe(expected);
      expect(field.value).toBe("");
    } finally {
      await view.close();
    }
  });

  it("prefills the qualified Codex model when switching OpenRouter to fixed", async () => {
    const view = editorFixture();
    const { container } = view;
    try {
      await view.create("family.openrouter");
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-app-codex");
      expect(container.textContent).toContain(i18n.t("providerBundle.openRouterHint"));
      await chooseModel("single");
      expect(container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel-codex")!.value)
        .toBe("openai/gpt-5.4");
    } finally {
      await view.close();
    }
  });

  it.each(["github_copilot", "kiro_oauth"] as const)("offers account models for %s allowlists and saves the original fixed defaults", async (product) => {
    const view = editorFixture();
    const { container } = view;
    const familyId = "family." + product;
    mocks.accounts = [{ id: "bound", provider: product, authIdentityGeneration: 1, login: "bound", is_default: true } as ManagedAuthAccount];
    const id = "claude-opus-4.8";
    const rows = [{ id, upstreamModel: id }];
    const menu = { fixed: rows, request: rows, test: rows, diagnostic: [] };
    mocks.fetchOAuthModelMenu.mockResolvedValue({ status: "ready", suggestions: [], apps: { claude: menu, codex: menu } });
    mocks.upsertBundle.mockResolvedValue({ ...fixture(), familyId });
    try {
      await view.create(familyId);
      await openPanel(container, "#bundle-card-surfaces");
      expect(container.querySelector("#bundle-card-surfaces")!.textContent).toContain(i18n.t("providerSetup.section.models"));
      await openPanel(container, "#bundle-app-claude");
      await chooseModel("allowlist");
      const candidate = () => Array.from(container.querySelectorAll<HTMLButtonElement>("button[aria-pressed]"))
        .find((b) => b.textContent?.includes(id));
      await vi.waitFor(() => expect(candidate()).toBeDefined());
      expect(mocks.fetchOAuthModelMenu.mock.calls[0][0]).toMatchObject({ familyId, accountId: "bound" });
      await act(async () => candidate()!.click());
      expect(candidate()!.getAttribute("aria-pressed")).toBe("true");
      const copilot = product === "github_copilot";
      const models = copilot ? ["claude-sonnet-5", "gpt-5.5"] : ["claude-sonnet-4-8", "claude-sonnet-4-8"];
      for (const [i, app] of ["claude", "codex"].entries()) {
        await openPanel(container, "#bundle-app-" + app);
        if (copilot || app === "claude") await chooseModel("single");
        expect(container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel-" + app)!.value).toBe(models[i]);
      }
      await act(async () => control("bundleActions.saveConnect").click());
      const saved: ProviderBundleWriteDraft = mocks.upsertBundle.mock.calls[0][0];
      expect(saved.surfaces.map((s) => [s.modelPolicy, s.upstreamModel, s.requestFilter]))
        .toEqual(models.map((model) => ["single", model, undefined]));
    } finally {
      await view.close();
    }
  });

  it("focuses the selected model control and places the title above the scope", async () => {
    const view = editorFixture();
    try {
      await view.render(fixture(), OWNER_SCOPE, { initialSection: "model" });
      const group = modelGroups(view.container)[0];
      const scope = view.container.querySelector("#bundle-field-modelScope")!;
      await vi.waitFor(() => expect(document.activeElement?.matches('input[type="radio"]:checked, [role="tab"][aria-selected="true"]')).toBe(true));
      const title = Array.from(view.container.querySelectorAll("h2,h3,legend,span,p"))
        .find((item) => item.textContent === i18n.t("serverProviderForm.model.title"))!;
      expect(title.compareDocumentPosition(scope) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      expect(group.getAttribute("aria-label") || group.getAttribute("aria-labelledby")).toBeTruthy();
      expect(group.querySelector("label span.text-muted-foreground")?.classList.contains("font-normal")).toBe(true);
    } finally { await view.close(); }
  });

  it("titles model impacts and names both unsaved sections only when both changed", async () => {
    const view = editorFixture();
    const { container } = view;
    await i18n.changeLanguage("zh");
    try {
      await view.render(listedBundle(), OWNER_SCOPE, { initialSection: "model" });
      const footer = () => saveButton().parentElement!.querySelector('[role="status"]')!.textContent;
      await chooseModel("allowlist");
      await act(async () => inputValue(container.querySelector("#bundle-field-modelPolicy")!, "Manual"));
      expect(footer()).toBe("");
      expect(container.textContent).toContain("保存后，正在使用的人会受影响");
      await openPanel(container, "#bundle-card-share");
      await act(async () => inputValue(totalLimit(container), "1000000"));
      expect(footer()).toBe("未保存：配置、共享");
      await visitSection(container, "models");
      await chooseModel("all");
      expect(footer()).toBe("");
    } finally { await view.close(); await i18n.changeLanguage("en"); }
  });

  it.each(["global", "per_app"] as const)("keeps a blank fixed model neutral and out of warnings in %s", async (scope) => {
    const view = editorFixture();
    const { container } = view;
    const bundle = fixture();
    bundle.modelPolicyScope = scope;
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      const separate = scope === "per_app";
      if (separate) await openPanel(container, "#bundle-app-codex");
      await chooseModel("single");
      const input = container.querySelector<HTMLInputElement>("#bundle-field-upstreamModel" + (separate ? "-codex" : ""))!;
      const dots = () => container.querySelectorAll("#bundle-nav-models .bg-danger, #bundle-app-codex .bg-danger");
      const hint = () => container.querySelector<HTMLButtonElement>("#bundle-issue")!;
      expect(input.value).toBe("");
      expect(saveButton().disabled).toBe(true);
      expect(input.getAttribute("aria-invalid")).not.toBe("true");
      expect(dots()).toHaveLength(0);
      expect(hint().classList.contains("text-destructive")).toBe(false);
      expect(modelGroups(container)[0].textContent).toContain(i18n.t("providerBundle.validation.upstreamModelRequired"));
      expect(container.textContent).not.toContain(i18n.t("providerEdit.impact"));
      if (separate) {
        await act(async () => hint().click());
        await vi.waitFor(() => expect(document.activeElement).toBe(input));
        expect(input.getAttribute("aria-invalid")).toBe("true");
        expect(dots()).toHaveLength(2);
      }
      await act(async () => inputValue(input, "relay-model"));
      expect(saveButton().disabled).toBe(false);
      expect(container.textContent).toContain(i18n.t("providerEdit.impact"));
      await act(async () => inputValue(input, ""));
      expect(input.getAttribute("aria-invalid")).toBe("true");
      expect(dots()).toHaveLength(2);
      expect(hint().classList.contains("text-destructive")).toBe(true);
      expect(saveButton().disabled).toBe(true);
      expect(container.textContent).not.toContain(i18n.t("providerEdit.impact"));
      await chooseModel("all");
      expect(hint()).toBeNull();
    } finally { await view.close(); }
  });

  it("keeps an empty list neutral until explicitly cleared, even without a footer click", async () => {
    const view = editorFixture();
    const { container } = view;
    try {
      await view.render(fixture(), OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      const input = container.querySelector<HTMLInputElement>("#bundle-field-modelPolicy")!;
      expect(input.getAttribute("aria-invalid")).not.toBe("true");
      const redDots = () => container.querySelectorAll("#bundle-nav-models .bg-danger, #bundle-app-codex .bg-danger");
      expect(redDots()).toHaveLength(0);
      expect(container.querySelector("#bundle-issue")?.classList.contains("text-destructive")).toBe(false);
      await act(async () => inputValue(input, "Manual"));
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      await act(async () => control("providerEdit.clearModels").click());
      expect(input.getAttribute("aria-invalid")).toBe("true");
      expect(redDots()).toHaveLength(2);
      expect(container.querySelector("#bundle-issue")?.classList.contains("text-destructive")).toBe(true);
      expect(saveButton().disabled).toBe(true);
    } finally { await view.close(); }
  });

  it("keeps matching text out of dirty state and the save across choices and scope changes", async () => {
    const view = editorFixture();
    const { container } = view;
    const bundle = fixture();
    for (const s of Object.values(bundle.surfaces)) if (s) setRuntime(s, bundle.id, ["old"]);
    mocks.fetchSavedModels.mockResolvedValue({ models: [{ id: "gpt-one" }] });
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await vi.waitFor(() => expect(container.textContent).toContain("gpt-one"));
      await act(async () => inputValue(container.querySelector("#bundle-field-modelPolicy")!, "gpt"));
      expect(saveButton().disabled).toBe(true);
      expect(container.textContent).not.toContain(i18n.t("providerEdit.pendingId", { model: "gpt" }));
      await chooseModel("all");
      await chooseModel("denylist");
      const scope = (key: string) => act(async () => {
        control("providerBundle.modelScope" + key).dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 }));
      });
      await scope("PerApp");
      await scope("Global");
      await visitSection(container, "connection");
      await act(async () => inputValue(container.querySelector("#bundle-field-name")!, "Edited"));
      await visitSection(container, "models");
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle.mock.calls[0][0].requestFilter).toEqual({ mode: "denylist", models: ["old"] });
    } finally { await view.close(); }
  });

  it("reclassifies pending text when the catalog arrives and keeps the search for multiple picks", async () => {
    const view = editorFixture();
    const bundle = fixture();
    setRuntime(bundle.surfaces.codex!, bundle.id);
    let resolve!: (value: unknown) => void;
    mocks.fetchSavedModels.mockReturnValue(new Promise((done) => { resolve = done; }));
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      const group = modelGroups(view.container)[0];
      const input = group.querySelector<HTMLInputElement>('input[type="search"]')!;
      const pending = i18n.t("providerEdit.pendingId", { model: "gpt" });
      await act(async () => inputValue(input, "gpt"));
      expect(group.textContent).toContain(pending);
      expect(saveButton().disabled).toBe(false);
      await act(async () => resolve({ models: [{ id: "gpt-one" }, { id: "gpt-two" }, { id: "other" }] }));
      const options = () => group.querySelectorAll<HTMLButtonElement>("button[aria-pressed]");
      await vi.waitFor(() => expect(options()).toHaveLength(2));
      expect(group.textContent).not.toContain(pending);
      expect(saveButton().disabled).toBe(true);
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      expect(saveButton().disabled).toBe(true);
      for (const button of options()) {
        await act(async () => button.click());
        expect(input.value).toBe("gpt");
        expect(button.getAttribute("aria-pressed")).toBe("true");
      }
      await act(async () => inputValue(input, "other"));
      expect(group.textContent).not.toContain(i18n.t("providerEdit.pendingId", { model: "other" }));
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      expect(options()[0].getAttribute("aria-pressed")).toBe("true");
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle.mock.calls[0][0].requestFilter).toEqual({
        mode: "allowlist", models: ["gpt-one", "gpt-two", "other"],
      });
    } finally { await view.close(); }
  });

  it("saves a pending ID only when it has no catalog match", async () => {
    const view = editorFixture();
    const bundle = fixture();
    setRuntime(bundle.surfaces.codex!, bundle.id);
    mocks.fetchSavedModels.mockResolvedValue({ models: [{ id: "gpt-one" }] });
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      const group = modelGroups(view.container)[0];
      const input = group.querySelector<HTMLInputElement>('input[type="search"]')!;
      await vi.waitFor(() => expect(group.textContent).toContain("gpt-one"));
      await act(async () => inputValue(input, "gpt"));
      expect(saveButton().disabled).toBe(true);
      expect(input.getAttribute("aria-invalid")).not.toBe("true");
      await act(async () => inputValue(input, "gpt-new"));
      expect(group.textContent).toContain(i18n.t("providerEdit.pendingId", { model: "gpt-new" }));
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle.mock.calls[0][0].requestFilter).toEqual({ mode: "allowlist", models: ["gpt-new"] });
    } finally { await view.close(); }
  });

  it.each(["allowlist", "denylist"])("keeps an empty %s selected and links to its error", async (mode) => {
    const view = editorFixture();
    const { container } = view;
    try {
      await view.render(fixture(), OWNER_SCOPE, { initialSection: "model" });
      const group = modelGroups(container)[0];
      const radios = Array.from(group.querySelectorAll<HTMLInputElement>('input[type="radio"]'));
      expect(radios.map((r) => r.value)).toEqual(["all", "allowlist", "denylist", "single"]);
      expect(new Set(radios.map((r) => r.name)).size).toBe(1);
      expect(radios[0].checked).toBe(true);
      expect(group.querySelector('input[type="search"]')).toBeNull();
      await chooseModel(mode);
      const input = () => container.querySelector<HTMLInputElement>("#bundle-field-modelPolicy")!;
      const empty = () => {
        expect(group.querySelector<HTMLInputElement>("input:checked")!.value).toBe(mode);
        expect(input().getAttribute("aria-invalid")).toBe("true");
        const message = i18n.t("providerBundle.validation.requestFilterEmpty");
        expect(group.querySelector('[role="alert"]')!.textContent).toBe(message);
        expect(container.querySelector("#bundle-issue")?.textContent).toContain(message);
        expect(saveButton().disabled).toBe(true);
      };
      expect(input().getAttribute("aria-invalid")).not.toBe("true");
      expect(group.textContent).toContain(i18n.t("providerBundle.validation.requestFilterEmpty"));
      expect(saveButton().disabled).toBe(true);
      await visitSection(container, "connection");
      await act(async () => container.querySelector<HTMLButtonElement>("#bundle-issue")!.click());
      await vi.waitFor(() => expect(document.activeElement).toBe(input()));
      empty();
      const add = async () => {
        await act(async () => inputValue(input(), "Manual"));
        expect(saveButton().disabled).toBe(false);
        await act(async () => input().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      };
      await add();
      const remove = () => group.querySelector<HTMLButtonElement>('button[aria-label="' +
        i18n.t("providerBundle.removeModelId", { model: "Manual" }) + '"]')!;
      await act(async () => remove().click());
      empty();
      await add();
      await chooseModel("single");
      await act(async () => inputValue(group.querySelector("#bundle-field-upstreamModel")!, "fixed"));
      await chooseModel("all");
      expect(saveButton().disabled).toBe(true);
      await chooseModel("single");
      expect(group.querySelector<HTMLInputElement>("#bundle-field-upstreamModel")!.value).toBe("fixed");
      await chooseModel(mode);
      expect(remove()).not.toBeNull();
      await act(async () => control("providerEdit.clearModels").click());
      empty();
      await chooseModel("all");
      expect(container.querySelector("#bundle-issue")).toBeNull();
      expect(saveButton().disabled).toBe(true);
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it.each(["all", "empty", "allowlist", "denylist", "single"] as const)("reads %s without dirtying the editor", async (choice) => {
    const view = editorFixture();
    const bundle = fixture();
    for (const s of Object.values(bundle.surfaces)) {
      if (!s) continue;
      setRuntime(s, bundle.id);
      s.runtime!.modelPolicy = choice === "single" ? { mode: "single", upstreamModel: "old" } : {
        mode: "passthrough", requestFilter: choice === "all" ? undefined : choice === "empty"
          ? { mode: "allowlist", models: [] } : { mode: choice, models: ["old"] },
      };
    }
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      expect(modelGroups(view.container)[0].querySelector<HTMLInputElement>("input:checked")!.value)
        .toBe(choice === "empty" ? "all" : choice);
      expect(view.container.querySelector("#bundle-issue")).toBeNull();
      expect(saveButton().disabled).toBe(true);
    } finally { await view.close(); }
  });

  it("allows manual IDs after the catalog fails and ignores an inactive invalid list", async () => {
    const view = editorFixture();
    const bundle = fixture();
    setRuntime(bundle.surfaces.codex!, bundle.id);
    mocks.fetchSavedModels.mockRejectedValue(new Error("offline"));
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      const group = modelGroups(view.container)[0];
      await vi.waitFor(() => expect(group.textContent).toContain(i18n.t("providerEdit.modelLoadFailed")));
      const input = group.querySelector<HTMLInputElement>('input[type="search"]')!;
      await act(async () => inputValue(input, "Manual"));
      const add = Array.from(group.querySelectorAll("button")).find((b) =>
        b.textContent === i18n.t("providerBundle.addModelId", { model: "Manual" }))!;
      await act(async () => add.click());
      expect(group.textContent).toContain(i18n.t("providerEdit.modelCount", { count: 1 }));
      await act(async () => inputValue(input, "bad*"));
      expect(input.getAttribute("aria-invalid")).toBe("true");
      await chooseModel("single");
      await act(async () => inputValue(group.querySelector("#bundle-field-upstreamModel")!, "only"));
      await act(async () => saveButton().click());
      const saved = mocks.upsertBundle.mock.calls[0][0];
      expect(saved.modelPolicy).toBe("single");
      expect(saved.upstreamModel).toBe("only");
      expect(saved.requestFilter).toBeUndefined();
    } finally { await view.close(); }
  });

  it("filters candidates in the exact ID field and pastes exact IDs atomically", async () => {
    const view = editorFixture(),
      bundle = fixture();
    const { container } = view;
    setRuntime(bundle.surfaces.codex!, bundle.id);
    mocks.fetchSavedModels.mockResolvedValue({ models: [{ id: "Alpha" }] });
    mocks.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
    try {
      await view.render(bundle, OWNER_SCOPE, { initialSection: "model" });
      await chooseModel("allowlist");
      await chooseModel("denylist");
      const search = container.querySelector<HTMLInputElement>('input[type="search"]')!;
      expect(search.id).toBe("bundle-field-modelPolicy");
      await act(async () => inputValue(search, "alp"));
      const candidate = () =>
        Array.from(container.querySelectorAll<HTMLButtonElement>("button[aria-pressed]")).find((b) =>
          b.textContent?.includes("Alpha"),
        );
      await vi.waitFor(() => expect(candidate()).toBeDefined());
      await act(async () => candidate()!.click());
      const exact = container.querySelector<HTMLInputElement>("#bundle-field-modelPolicy")!;
      expect(exact.value).toBe("alp");
      const paste = (text: string) => {
        const event = new Event("paste", { bubbles: true, cancelable: true });
        Object.defineProperty(event, "clipboardData", { value: { getData: () => text } });
        exact.dispatchEvent(event);
      };
      await act(async () => paste("bad*,ignored"));
      expect(container.textContent).not.toContain("ignored");
      await act(async () => paste("Beta,Alpha\nBeta\nalpha"));
      await act(async () => saveButton().click());
      expect(mocks.upsertBundle).toHaveBeenCalledWith(
        expect.objectContaining({ requestFilter: { mode: "denylist", models: ["Alpha", "Beta", "alpha"] } }),
      );
    } finally {
      await view.close();
    }
  });
  it("restores provider test models only on the original automatic interface", async () => {
    const view = editorFixture(),
      bundle = fixture();
    bundle.enabledApps = ["claude", "codex"];
    const { container } = view;
    try {
      await view.render(bundle);
      await openPanel(container, "#bundle-card-surfaces");
      await openPanel(container, "#bundle-card-diagnostics");
      const model = () => container.querySelector<HTMLInputElement>("#provider-bundle-test-model")!;
      const toggle = () =>
        act(async () => container.querySelector<HTMLButtonElement>("#surface-codex-enabled")!.click());
      await act(async () => inputValue(model(), "codex-only"));
      await toggle();
      expect(model().value).toBe("");
      await act(async () => inputValue(model(), "claude-only"));
      await toggle();
      expect(model().value).toBe("codex-only");
      await toggle();
      expect(model().value).toBe("claude-only");
    } finally {
      await view.close();
    }
  });

  it("waits for the initial Share read and preserves a draft across a remote deletion", async () => {
    const view = editorFixture(),
      bundle = fixture(),
      { container } = view;
    const refresh = () => view.render(bundle, OWNER_SCOPE, {}, false);
    try {
      mocks.shares = undefined;
      await view.render(bundle);
      await act(async () =>
        inputValue(container.querySelector<HTMLInputElement>("#bundle-field-name")!, "Changed"),
      );
      expect(saveButton().disabled).toBe(true);
      expect(container.querySelector("#bundle-share-enabled")).toBeNull();
      mocks.shareReadError = true;
      await refresh();
      await act(async () => control("providerEdit.refresh").click());
      expect(mocks.refetch).toHaveBeenCalledOnce();
      mocks.shareReadError = false;
      mocks.shares = [
        {
          id: "existing",
          bindings: { codex: bundle.id },
          status: "active",
          ownerEmail: "owner@example.com",
          parallelLimit: 3,
          tokenLimit: -1,
          shareSlug: "demo-test",
          configRevision: 3,
        } as ShareRecord,
      ];
      await refresh();
      await openPanel(container, "#bundle-card-share");
      expect(saveButton().disabled).toBe(false);
      const limit = container.querySelector<HTMLInputElement>("#bundle-share-parallel-limit")!;
      await act(async () => inputValue(limit, "15"));
      mocks.shares = [];
      await refresh();
      expect(limit.value).toBe("15");
      expect(saveButton().disabled).toBe(true);
      await act(async () => control("share.userLimit.reloadShare").click());
      expect(container.querySelector("#bundle-share-parallel-limit")).toBeNull();
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Changed");
      expect(saveButton().disabled).toBe(false);
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
    } finally {
      await view.close();
    }
  });

  it("restores manual nested choices across visits, isolating providers, leases and duplicate drafts", async () => {
    const view = editorFixture();
    const { container, expanded } = view;
    const bundle = fixture();
    const advanced = () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("providerBundle.authAdvanced"))!;
    const more = () => Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("providerBundle.moreOptions"))!;
    try {
      await view.render(bundle);
      expect(container.querySelector('[role="tab"][id^="bundle-nav-"][aria-selected="true"]')?.id).toBe("bundle-nav-connection");
      expect(["claude", "codex", "gemini"].map((app) => expanded("bundle-interface-" + app))).toEqual(["false", "false", "false"]);
      await visitSection(container, "models");
      expect(container.querySelector("#bundle-shared-policy")).toBeNull();
      expect(modelGroups(container)).toHaveLength(1);
      await visitSection(container, "advanced");
      expect(container.querySelectorAll('[id^="bundle-card-"][aria-expanded="true"]')).toHaveLength(0);
      await visitSection(container, "connection");
      await openPanel(container, "#bundle-interface-codex");
      expect(advanced().getAttribute("aria-expanded")).toBe("false");
      await act(async () => advanced().click());
      expect(more().getAttribute("aria-expanded")).toBe("false");
      await act(async () => more().click());
      const row = container.querySelector<HTMLButtonElement>("#bundle-interface-codex")!;
      await act(async () => row.click());
      expect(container.querySelector("#surface-codex-user-agent")).toBeNull();
      await act(async () => row.click());
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      await openPanel(container, "#bundle-interface-claude");
      expect(advanced().getAttribute("aria-expanded")).toBe("false");
      await openPanel(container, "#bundle-interface-codex");
      expect(saveButton().disabled).toBe(true);
      await act(async () => container.querySelector<HTMLButtonElement>('button[title="' + i18n.t("common.back") + '"]')!.click());
      expect(view.cancel).toHaveBeenCalledOnce();

      await view.render({ ...bundle, name: "Renamed", revision: 2 });
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      const tenant = { role: "tenant", leaseId: "first", commands: new Set<string>() } as const;
      await view.render(bundle, tenant);
      expect(expanded("bundle-interface-codex")).toBe("false");
      await openPanel(container, "#bundle-card-clients");
      await view.render(bundle, { ...tenant, leaseId: "second" });
      await visitSection(container, "access");
      expect(expanded("bundle-card-clients")).toBe("false");
      await view.render({ ...bundle, id: "other-provider" });
      expect(expanded("bundle-interface-codex")).toBe("false");
      await view.render(bundle, OWNER_SCOPE, { duplicate: true });
      expect(expanded("bundle-interface-codex")).toBe("false");
      await view.render(bundle);
      expect(container.querySelector("#surface-codex-user-agent")).not.toBeNull();
      await visitSection(container, "access");
      expect(expanded("bundle-card-clients")).toBe("false");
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
      expect(container.querySelector("#bundle-shared-policy")).toBeNull();
      expect(modelGroups(container)).toHaveLength(1);
      expect(saved()).toHaveLength(0);
      await openPanel(container, "#bundle-card-clients");
      const manual = saved();
      await view.render(bundle);
      expect(container.querySelector("#bundle-nav-connection")?.getAttribute("aria-selected")).toBe("true");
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
      await visitSection(container, "access");
      expect(expanded("bundle-card-clients")).toBe("true");
      await visitSection(container, "health");
      expect(container.querySelector("#provider-bundle-codex-test-model")).toBeNull();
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
      await visitSection(view.container, "access");
      expect(view.expanded("bundle-card-clients")).toBe("false");
      await openPanel(view.container, "#bundle-card-clients");
      await view.render(bundle);
      await visitSection(view.container, "access");
      expect(view.expanded("bundle-card-clients")).toBe("true");
      expect(saveButton().disabled).toBe(true);
    } finally { write.mockRestore(); await view.close(); }
  });
});

describe("Provider Bundle editor save stages", () => {
  it("shows the only Gemini interface in full from a model link and on a normal visit", async () => {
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
      expect(container.textContent).toContain(i18n.t("providerBundle.modelRequestedOnly"));
      const group = modelGroups(container)[0];
      const choices = group.querySelectorAll<HTMLInputElement>('input[type="radio"]');
      expect(Array.from(choices, (o) => o.value)).toEqual(["all", "allowlist", "denylist"]);
      await chooseModel("allowlist", group);
      expect(choices[1].closest("label")!.parentElement!.querySelector("input[type=search]")).not.toBeNull();
      expect(container.querySelector("#bundle-field-modelPolicy")).not.toBeNull();
      expect(container.querySelector("#bundle-field-upstreamModel")).toBeNull();
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor key="normal-visit" bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      await openPanel(container, "#bundle-card-surfaces");
      expect(container.querySelector("#bundle-app-gemini")?.hasAttribute("aria-expanded")).toBe(false);
      expect(container.querySelector("#surface-gemini-enabled")?.getAttribute("aria-checked")).toBe("true");
      expect(modelGroups(container)[0].querySelector<HTMLInputElement>("input:checked")!.value).toBe("all");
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
        field.querySelector(":scope > legend")?.textContent === i18n.t("providerBundle.modelScopeMergeTitle", { count: 3 }))!;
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
      expect(modelGroups(container)).toHaveLength(1);
      const row = container.querySelector<HTMLButtonElement>("#bundle-app-codex")!;
      await act(async () => row.click());
      expect(container.querySelector("#surface-codex-enabled")?.getAttribute("aria-checked")).toBe("true");
      expect(modelGroups(container)[0].querySelector<HTMLInputElement>('input:checked')?.value).toBe("denylist");
      const reopened = await openMerge();
      const codex = Array.from(reopened.querySelectorAll("label"))
        .find((label) => label.textContent?.includes("codex-only"))!;
      await act(async () => codex.querySelector("input")!.click());
      expect(reopened.querySelector("[aria-live]")?.textContent).toContain("claude-only");
      await act(async () => findButton(reopened, "providerBundle.modelScopeMergeConfirm").click());
      const filters = modelGroups(container);
      expect(filters).toHaveLength(1);
      expect(filters[0].querySelector<HTMLInputElement>('input:checked')?.value).toBe("denylist");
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

  it("hides archived cards, filters and edit links while preserving the full order", async () => {
    const archived = { ...fixture(), id: "archived", familyId: "family.deepseek_account", name: "Renamed web account" };
    const saved = [archived, fixture()];
    mocks.getBundles.mockResolvedValue(saved);
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const previousUrl = window.location.href;
    try {
      window.history.replaceState(null, "", "?view=providers&editBundle=archived");
      await act(async () => root.render(
        <QueryClientProvider client={client}><Bundles /></QueryClientProvider>,
      ));
      await vi.waitFor(() => expect(container.textContent).toContain("Custom"));
      expect(container.textContent).not.toContain(archived.name);
      expect(container.querySelector('[aria-label^="DeepSeek Official"]')).toBeNull();
      expect(container.querySelector("#bundle-field-name")).toBeNull();
      expect(client.getQueryData(["provider-bundles"])).toEqual(saved);
      await act(async () => { client.setQueryData(["provider-bundles"], [archived]); });
      await vi.waitFor(() => expect(container.textContent).toContain(i18n.t("provider.noProviders")));
    } finally {
      await act(async () => root.unmount());
      client.clear();
      window.history.replaceState(null, "", previousUrl);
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
    setRuntime(codex,bundle.id,["Alpha"]);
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
        <QueryClientProvider client={client}><Bundles /></QueryClientProvider>,
      ));
      const mode = await vi.waitFor(() => {
        const group = modelGroups(container)[0];
        expect(group?.querySelector<HTMLInputElement>('input:checked')?.value).toBe("denylist");
        return group;
      });
      expect(window.location.search).toBe("?view=providers&editBundle=custom-editor");
      expect(mode.querySelectorAll('input[type="search"]')).toHaveLength(1);
      const ids = () => Array.from(container.querySelectorAll("button[aria-pressed]")).map(el=>el.textContent);
      await vi.waitFor(() => expect(ids()).toContain("menu-id"));
      expect(ids()).not.toContain("wire-alias");
      expect(mocks.fetchSavedModels).toHaveBeenCalledWith({
        app: "codex", providerId: bundle.id, providerRevision: codex.revision, runtimeFingerprint: "saved-codex",
      }, expect.anything());
      await chooseModel("allowlist", mode);
      await act(async () => {
        const input = Array.from(container.querySelectorAll<HTMLInputElement>("input"))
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
        await act(async () => root.render(<QueryClientProvider client={client}><Bundles /></QueryClientProvider>));
        await vi.waitFor(() => expect(button("cursorRetirement.preview")).toBeDefined());
        await act(async () => button("cursorRetirement.preview")!.click());
        await vi.waitFor(() => expect(container.textContent).toContain("share-one, share-two"));
        expect(container.textContent).toContain("cursor-composer-fast");
        expect(container.textContent).toContain("cursor-ask");
        expect(container.textContent).toContain(i18n.t("cursorRetirement.fast"));
        expect(container.querySelector("input")).toBeNull();
        expect(mocks.getBundleDeletePreview).toHaveBeenCalledWith(bundle.id);
        await act(async () => button("cursorRetirement.create")!.click());
        expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe(familyById("family.grok_oauth")!.label);
        expect(container.textContent).toContain(familyById("family.grok_oauth")!.label);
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
      await openPanel(container,"#bundle-card-share");
      expect(toggle("imageGenerationEnabled")?.getAttribute("aria-checked")).toBe("true");
      expect(toggle("imageEditEnabled")?.getAttribute("aria-checked")).toBe("false");
      expect(toggle("videoGenerationEnabled")?.getAttribute("aria-checked")).toBe("false");
      await act(async () => toggle("videoGenerationEnabled")!.click());
      await act(async () => saveButton().click());
      expect(mocks.shareSave).toHaveBeenCalledWith(expect.objectContaining({ shareId: legacy.id, grokMediaPolicy: after }));
      expect(mocks.onSaved).toHaveBeenCalledTimes(1);
      await open(saved);
      await openPanel(container, "#bundle-card-share");
      expect(toggle("videoGenerationEnabled")?.getAttribute("aria-checked")).toBe("true");
      await open({ ...saved, configRevision: 3, grantCapabilityPolicy: true });
      await openPanel(container, "#bundle-card-share");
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
      const custom = container.querySelector<HTMLButtonElement>('#bundle-section-family [role="group"] button')!;
      expect(custom.textContent).toContain(i18n.t("providerBundle.familyCustom"));
      await act(async () => custom.click());
      expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Custom");
      expect(container.querySelector('[title="Custom"]')?.querySelectorAll("svg circle").length).toBe(3);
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

  it("checks a new Custom connection before saving, then saves every interface from one address and Key", async () => {
    mocks.checkBundleDraft.mockImplementation(async (bundle: ProviderBundleWriteDraft, { app, probe, model }) => ({
      probe,
      results: bundle.surfaces.filter((s) => s.enabled && (!app || s.app === app)).map((s) => ({
        app: s.app, outcome: "success", upstreamChecked: true, latencyMs: 4, model,
        models: probe === "models" ? [{ id: "vendor-large", upstreamModel: "vendor-large" }] : [],
      })),
    }));
    mocks.upsertBundle.mockResolvedValue({ ...fixture(), revision: 1 });
    mocks.shareSave.mockResolvedValue(undefined);
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const type = (id: string, value: string) => act(async () => {
      const input = container.querySelector<HTMLInputElement>("#" + id)!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const press = (key: string) => act(async () => Array.from(container.querySelectorAll("button"))
      .find((button) => button.textContent === i18n.t(key))!.click());
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor initialFamilyId="family.custom_http" onSaved={mocks.onSaved} onCancel={() => {}} />
      </QueryClientProvider>));
      // A blank form names no problem until it is used.
      expect(container.querySelector("#bundle-issue")).toBeNull();
      await press("providerSetup.check");
      expect(mocks.checkBundleDraft).not.toHaveBeenCalled();
      await vi.waitFor(() => expect(document.activeElement?.id).toBe("bundle-field-endpoint"));
      expect(container.querySelector("#bundle-field-endpoint-error")?.textContent)
        .toBe(i18n.t("providerBundle.validation.sharedEndpointInvalid"));
      await type("bundle-field-endpoint", "https://relay.example/v1");
      await type("bundle-field-surfaceSecret", "sk-shared");
      await press("providerSetup.check");
      expect(mocks.checkBundleDraft).toHaveBeenCalledTimes(1);
      expect(mocks.checkBundleDraft.mock.calls[0][1]).toEqual({ probe: "models" });
      expect(container.textContent).toContain(i18n.t("providerSetup.needsModel", { total: 3, missing: 3 }));
      expect(container.textContent).toContain("https://relay.example/v1/messages");
      await press("providerSetup.sendTest");
      const sent = mocks.checkBundleDraft.mock.calls.slice(1).map(([, options]) => options);
      expect(sent.map(({ app, probe }) => ({ app, probe }))).toEqual(
        ["claude", "codex", "gemini"].map((app) => ({ app, probe: "request" })));
      expect(sent.every(({ model }) => model)).toBe(true);
      // A result never outlives the inputs it describes.
      await type("bundle-field-surfaceSecret", "sk-final");
      expect(container.textContent).not.toContain(i18n.t("providerSetup.needsModel", { total: 3, missing: 3 }));
      expect(mocks.upsertBundle).not.toHaveBeenCalled();
      await press("bundleActions.saveConnect");
      const write = mocks.upsertBundle.mock.calls[0]![0] as ProviderBundleWriteDraft;
      expect(write.surfaces.map((s) => [s.enabled, s.endpoint, s.customBinding?.authScheme,
        s.credentialPatches?.["/settingsConfig/apiKey"]])).toEqual(
        [0, 1, 2].map(() => [true, "https://relay.example/v1", "bearer", { action: "replace", value: "sk-final" }]));
      expect(JSON.stringify(localStorage)).not.toContain("sk-");
    } finally {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    }
  });

  it("aborts a running check when the editor closes and shows why an upstream refused", async () => {
    let signal: AbortSignal | undefined;
    mocks.checkBundleDraft.mockImplementationOnce(async () => ({ probe: "models", results: [{
      app: "codex", outcome: "auth", upstreamChecked: true, statusCode: 401, latencyMs: 3, message: "bad key", models: [],
    }] })).mockImplementationOnce((_bundle, _options, next: AbortSignal) => {
      signal = next;
      return new Promise(() => {});
    });
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const check = () => act(async () => container.querySelector<HTMLButtonElement>("#bundle-check")!.click());
    await act(async () => root.render(<QueryClientProvider client={client}>
      <ProviderBundleEditor bundle={fixture()} onSaved={mocks.onSaved} onCancel={() => {}} />
    </QueryClientProvider>));
    await check();
    const status = container.querySelector('[role="status"].rounded-md')!;
    expect(status.textContent).toContain(i18n.t("providerSetup.outcome.auth"));
    expect(status.textContent).toContain("HTTP 401");
    expect(status.textContent).toContain("bad key");
    expect(status.textContent).not.toContain(i18n.t("providerSetup.sendTest"));
    // Checking a saved Provider keeps its stored Key and changes nothing.
    expect(mocks.checkBundleDraft.mock.calls[0][0].surfaces[1].credentialPatches).toEqual({ "/settingsConfig/apiKey": { action: "keep" } });
    expect(saveButton().disabled).toBe(true);
    await check();
    expect(signal?.aborted).toBe(false);
    await act(async () => root.unmount());
    expect(signal?.aborted).toBe(true);
    client.clear();
    container.remove();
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
      await openPanel(container, "#bundle-interface-claude");
      const advanced = Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("providerBundle.authAdvanced"))!;
      await act(async () => advanced.click());
      expect(container.textContent).toContain("Authorization: Bearer");
      expect(container.querySelector("#provider-bundle-quick-preset")).toBeNull();
      await openPanel(container,"#bundle-card-identity");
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
        subscriptionLevel: "CodeBuddy个人体验版",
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
        await openPanel(container, "#bundle-card-surfaces");
        expect(container.querySelector("#bundle-app-claude")?.hasAttribute("aria-expanded")).toBe(false);
        expect(container.querySelector("#surface-claude-enabled")).not.toBeNull();
        expect(container.querySelector("#bundle-app-codex")?.hasAttribute("aria-expanded")).toBe(false);
        expect(container.textContent!.includes("CodeBuddy个人体验版")).toBe(product === "codebuddy_oauth");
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
      await openPanel(container, "#bundle-card-diagnostics");
      await openPanel(container, "#bundle-card-surfaces");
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
      const fetchedAtMs = Date.now() - 360_000;
      mocks.fetchDevinAccountModels.mockResolvedValueOnce({
        accountId: "devin-connected", authIdentityGeneration: 1, stale: true,
        source: "devin_cached_model_configs", fetchedAtMs,
        models: [{ id: "swe-2-1-max", displayName: "SWE-2.1", effort: "max" }],
      });
      const refresh = upstream.parentElement!.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("devinOauth.models.refresh")}"]`)!;
      await act(async () => refresh.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.fetchDevinAccountModels.mock.lastCall?.[1]).toBe(true);
      expect(container.textContent).toContain(i18n.t("devinOauth.models.cached", { time: new Date(fetchedAtMs).toLocaleString() }));
      expect(choose.disabled).toBe(false);
      await act(async () => refresh.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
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
      await openPanel(container, "#bundle-interface-claude");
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
  const alice = mocks.shares![0].userGrants!["alice@example.com"];
  mocks.shareSave.mockRejectedValueOnce(new TypeError("Connection closed")).mockResolvedValue({
    ...mocks.shares![0], userGrants: { "alice@example.com": { ...alice, policy: { ...alice.policy, allowedOperations: ["tool.web_search"] } } },
  });
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container), client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><ProviderBundleEditor bundle={bundle} onSaved={mocks.onSaved} onCancel={() => {}} /></QueryClientProvider>));
    await openPanel(container,"#bundle-card-share");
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
    mocks.shares = [{ ...mocks.shares![0], configRevision: 2 }];
    // The polling query now sees a newer revision. The same reviewed receipt is still safe to replay.
    await openPanel(container,"#bundle-card-identity");
    expect(saveButton().disabled).toBe(false);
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
    await renameAndSave(bundle, async (container) => {
      expect(mocks.onSaved).not.toHaveBeenCalled();
      expect(container.textContent).toContain(i18n.t("providerEdit.pending"));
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
      expect(mocks.onSaved.mock.calls[0]).toHaveLength(1);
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
