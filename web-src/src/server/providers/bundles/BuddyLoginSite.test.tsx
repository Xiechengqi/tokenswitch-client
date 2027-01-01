import { beforeEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { CodeBuddySite, ManagedAuthAccount, BuddyCheckinView } from "@/lib/api/auth";
import type { BuddyProviderType, ProviderBundleView } from "@/lib/api/providers";
import { familyById } from "@/server/providerRegistry";
import { HttpResponseError } from "@/lib/runtime";
import i18n from "@/i18n";
import { visitSection } from "./editorTestUtils";
import { ProviderBundleEditor } from "./ProviderBundleEditor";
import { duplicateProviderBundleDraft, toProviderBundleWriteDraft } from "./bundleDraft";
import { CodeBuddyOAuthSection } from "@/components/providers/forms/CodeBuddyOAuthSection";
import { ManagedAccountSection } from "@/components/providers/forms/ManagedAccountSection";

const mocks = vi.hoisted(() => ({
  upsert: vi.fn(), get: vi.fn(), saved: vi.fn(), error: vi.fn(), start: vi.fn(),
  cancel: vi.fn(), importCredentials: vi.fn(), models: vi.fn(), poll: vi.fn(),
  getCheckin: vi.fn(), setCheckinPolicy: vi.fn(), runCheckin: vi.fn(),
  cachedQuota: vi.fn(), refreshQuota: vi.fn(),
  accounts: [] as ManagedAuthAccount[],
}));
vi.mock("sonner", () => ({ toast: { error: mocks.error, success: vi.fn() } }));
vi.mock("@/lib/api/subscription", () => ({ subscriptionApi: {
  getCachedOauthQuota: mocks.cachedQuota, refreshOauthQuota: mocks.refreshQuota,
} }));
vi.mock("@/lib/api/providers", () => ({ providersApi: {
  upsertBundle: mocks.upsert, getBundle: mocks.get,
  fetchBuddyAccountModels: mocks.models,
  getRequestDefaults: async () => ({ requestTimeoutSeconds: 300, streamFirstByteTimeoutSeconds: 300, streamIdleTimeoutSeconds: 300 }),
  getHealthCheckConfig: async () => ({ timeoutSeconds: 30, maxRetries: 0, degradedThresholdSeconds: 10, testModels: {} }),
} }));
vi.mock("@/lib/api/share", () => ({ shareApi: { saveProviderBundleShare: async () => undefined } }));
vi.mock("@/lib/api", async (original) => ({ ...await original<object>(), authApi: {
  authGetStatus: async (provider: string) => ({ provider, accounts: mocks.accounts, authenticated: true, default_account_id: null }),
  authStartLogin: mocks.start, authCancelLogin: mocks.cancel, authPollForAccount: mocks.poll,
} }));
vi.mock("@/lib/api/auth", async (original) => ({
  ...await original<object>(), authImportBuddyCredentials: mocks.importCredentials,
  authGetCheckin: mocks.getCheckin, authSetCheckinPolicy: mocks.setCheckinPolicy, authCheckin: mocks.runCheckin,
}));
vi.mock("@/lib/query/accounts", async (original) => ({
  ...await original<object>(), useManagedAccountsQuery: () => ({ data: mocks.accounts }),
}));
vi.mock("@/lib/query", async (original) => ({
  ...await original<object>(),
  useManagedAccountsQuery: () => ({ data: mocks.accounts }),
  useSharesQuery: () => ({ data: [] }),
  useClientTunnelQuery: () => ({ data: { config: { ownerEmail: "owner@example.com" } } }),
}));
vi.mock("@/components/providers/ShareUserGrantsEditor", () => ({ ShareUserGrantsEditor: () => null }));

// Exercise the editor's controlled value and save orchestration independently
// of Radix's pointer/focus implementation (human viewport checks stay separate).
vi.mock("@/components/ui/select", async () => {
  const React = await import("react");
  const SelectTrigger = () => null;
  return {
    Select: ({ children, value, onValueChange, disabled }: {
      children: React.ReactNode; value?: string; disabled?: boolean; onValueChange?: (value: string) => void;
    }) => {
      const trigger = React.Children.toArray(children).find((child) => React.isValidElement(child) && child.type === SelectTrigger);
      const props = React.isValidElement<Record<string, unknown>>(trigger) ? trigger.props : {};
      return <select {...props} value={value ?? ""} disabled={disabled}
        onChange={(event) => onValueChange?.(event.target.value)}>{children}</select>;
    },
    SelectTrigger, SelectValue: () => null,
    SelectContent: ({ children }: { children: React.ReactNode }) => <>{children}</>,
    SelectGroup: ({ children }: { children: React.ReactNode }) => <>{children}</>,
    SelectLabel: () => null, SelectSeparator: () => null,
    SelectItem: ({ value, children }: { value: string; children: React.ReactNode }) => <option value={value}>{children}</option>,
  };
});

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

function account(product: BuddyProviderType, site: CodeBuddySite): ManagedAuthAccount {
  return {
    id: "buddy-account", provider: product, authIdentityGeneration: 1,
    login: "fixture", displayName: "Fixture Account", avatar_url: null,
    authenticated_at: 1, is_default: false, github_domain: "", buddy: { site },
    subscriptionExpiry: { capability: "automatic", rule: null, ruleNextExpiresAt: null,
      automaticExpiresAt: null, legacyManualExpiresAt: null, manualExpiresAt: null,
      effectiveExpiresAt: null, source: null, kind: null },
  };
}

function fixture(product: BuddyProviderType, buddyLoginSite?: CodeBuddySite): ProviderBundleView {
  const family = familyById(`family.${product}`)!;
  return {
    id: "buddy-provider", familyId: family.familyId, name: "Buddy", revision: 1,
    buddyLoginSite, modelPolicyScope: "global", testApp: "codex", surfaceTestModels: {}, transport: {},
    supportedApps: ["claude", "codex", "gemini"], enabledApps: ["claude", "codex", "gemini"],
    credentialConfigured: true, credentialSlots: [],
    surfaces: Object.fromEntries(family.surfaces.map(({ app, profileId }) => [app, {
      app, profileId, revision: 1, providerType: product, providerTypeId: product,
      provider: { id: "buddy-provider", name: "Buddy", settingsConfig: { modelMapping: { mode: "single", upstreamModel: "auto" } },
        meta: { providerType: product, authBinding: { source: "managed_account", authProvider: product,
          accountId: "buddy-account", authIdentityGeneration: 1 } } },
      identity: { status: "bound" }, credentialConfigured: true, credentialSlots: [],
    }])),
  };
}

async function mount(bundle: ProviderBundleView) {
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryData(["account-capabilities"], [{ providerType: bundle.familyId.slice(7),
    inferenceBindingSupported: true, credentialOwnership: "managed_account", deprecatedForInference: false,
    supportsStartLogin: true, supportsImport: true,
  }]);
  const render = async () => {
    await act(async () => root.render(<QueryClientProvider client={client}>
      <ProviderBundleEditor bundle={bundle} onSaved={mocks.saved} onCancel={() => {}} />
    </QueryClientProvider>));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  };
  await render();
  // Sections keep running once visited, so account operations can be inspected from here on.
  await visitSection(container, "advanced");
  await visitSection(container, "connection");
  if (mocks.accounts.length) {
    await vi.waitFor(() => expect(container.textContent).toContain(i18n.t("accountAuth.addAnotherAccount")));
  }
  return {
    container, render,
    selector: () => container.querySelector<HTMLSelectElement>(`#${bundle.familyId.slice(7)}-login-site`)!,
    save: () => Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
      .find((button) => button.textContent === i18n.t("common.save"))!,
    close: async () => { await act(async () => root.unmount()); client.clear(); container.remove(); },
  };
}

async function choose(select: HTMLSelectElement, value: CodeBuddySite) {
  await act(async () => { select.value = value; select.dispatchEvent(new Event("change", { bubbles: true })); });
}

const initialCheckin: BuddyCheckinView = {
  supported: true, reason: null, enabled: true, effectiveEnabled: true, time: "09:00", timezone: "Asia/Shanghai", revision: 0,
  todayCheckedIn: false, pending: false, lastResult: null, nextRetryAt: null, quotaPending: false,
};

beforeEach(() => {
  localStorage.clear();
  vi.resetAllMocks(); mocks.accounts = []; mocks.cancel.mockResolvedValue(undefined);
  mocks.getCheckin.mockResolvedValue(initialCheckin);
  mocks.models.mockImplementation(async (identity) => ({ ...identity, models: [], stale: false, fetchedAtMs: 1 }));
  mocks.poll.mockResolvedValue(null);
  mocks.setCheckinPolicy.mockImplementation(async (_id, _generation, revision, enabled, time) => ({
    ...initialCheckin, revision: revision + 1, enabled, time,
  }));
  mocks.runCheckin.mockResolvedValue({ ...initialCheckin, todayCheckedIn: true,
    lastResult: { status: "success", atMs: Date.now(), message: "checked_in" } });
});

describe("Buddy provider check-in entry", () => {
  it("keeps check-in out of the authentication center", async () => {
    mocks.accounts = [account("workbuddy_oauth", "cn")];
    const container = document.createElement("div");
    const root = createRoot(container);
    const client = new QueryClient();
    try {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <CodeBuddyOAuthSection authProvider="workbuddy_oauth" context="auth-center" showLoggedInAccounts />
      </QueryClientProvider>));
      await vi.waitFor(() => expect(container.textContent).toContain("Fixture Account"));
      expect(mocks.getCheckin).not.toHaveBeenCalled();
      expect(container.querySelector("[data-account-checkin]")).toBeNull();
    } finally { await act(async () => root.unmount()); client.clear(); }
  });

  it("remembers the import disclosure across visits without retaining or submitting its contents", async () => {
    const bundle = fixture("workbuddy_oauth");
    const first = await mount(bundle);
    try {
      const details = first.container.querySelector("details")!;
      expect(details.open).toBe(false);
      await act(async () => details.querySelector("summary")!.click());
      expect(details.open).toBe(true);
      await act(async () => {
        const textarea = details.querySelector("textarea")!;
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "unsaved-import");
        textarea.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(first.save().disabled).toBe(true);
      expect(JSON.stringify(localStorage)).not.toContain("unsaved-import");
    } finally { await first.close(); }
    const reopened = await mount(bundle);
    try {
      const details = reopened.container.querySelector("details")!;
      expect(details.open).toBe(true);
      expect(details.querySelector("textarea")!.value).toBe("");
      expect(mocks.importCredentials).not.toHaveBeenCalled();
      expect(mocks.start).not.toHaveBeenCalled();
    } finally { await reopened.close(); }
  });

  it("keeps the default-on check-in controls only in provider settings under account operations and saves separately", async () => {
    mocks.accounts = [account("workbuddy_oauth", "cn")];
    const view = await mount(fixture("workbuddy_oauth"));
    try {
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.getCheckin).toHaveBeenCalledWith("buddy-account", 1, expect.any(AbortSignal));
      expect(mocks.setCheckinPolicy).not.toHaveBeenCalled();
      expect(mocks.runCheckin).not.toHaveBeenCalled();
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      expect(ops.textContent).toContain(i18n.t("providerBundle.cardAccountOps"));
      expect(ops.textContent).toContain(i18n.t("workBuddyCheckin.auto"));
      expect(ops.textContent).toContain(i18n.t("workBuddyCheckin.scheduled", { time: "09:00" }));
      expect(ops.textContent).not.toContain(i18n.t("providerBundle.cardAccountOpsSummary"));
      expect(ops.getAttribute("aria-expanded")).toBe("false");
      expect(view.container.querySelector("#bundle-card-features, #bundle-card-workbuddy-checkin, [data-account-checkin]")).toBeNull();
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      expect(content.textContent).toContain(i18n.t("buddyOps.accountTarget", { account: "Fixture Account" }));
      const toggle = content.querySelector<HTMLButtonElement>('[role="switch"]')!;
      expect(content.querySelector("label")?.htmlFor).toBe(toggle.id);
      expect(content.querySelector("label")?.textContent).toBe(i18n.t("workBuddyCheckin.auto"));
      expect(document.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent)
        .toBe(i18n.t("workBuddyCheckin.hint"));
      expect(content.querySelector<HTMLInputElement>('input[type="time"]')?.value).toBe("09:00");
      expect(toggle.getAttribute("aria-checked")).toBe("true");
      await visitSection(view.container, "connection");
      expect(view.container.querySelectorAll("[data-account-checkin]")).toHaveLength(1);
      expect(toggle.isConnected).toBe(true);
      await act(async () => toggle.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.setCheckinPolicy).toHaveBeenCalledWith("buddy-account", 1, 0, false, "09:00");
      await act(async () => ops.click());
      expect(ops.textContent).toContain(i18n.t("workBuddyCheckin.disabled"));
      expect(view.container.querySelector("[data-account-checkin]")).toBeNull();
      await act(async () => ops.click());
      expect(mocks.getCheckin).toHaveBeenCalledTimes(1);
      const run = Array.from(content.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("workBuddyCheckin.now"))!;
      expect(run).toBeDefined();
      await act(async () => run.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.runCheckin).toHaveBeenCalledWith("buddy-account", 1);
      expect(run.disabled).toBe(true);
      expect(view.save().disabled).toBe(true);
      expect(mocks.upsert).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("lets CodeBuddy opt out during background clock discovery without a manual status button", async () => {
    mocks.accounts = [{ ...account("codebuddy_oauth", "intl"), buddy: {
      site: "intl", checkinGuide: true, checkinSupported: true,
    } }];
    const cached = { ...initialCheckin, international: true, bound: true, automaticSupported: true,
      timezone: "", scheduleTimezone: null };
    mocks.getCheckin.mockResolvedValue(cached);
    mocks.setCheckinPolicy.mockResolvedValue({ ...cached, enabled: false, effectiveEnabled: false, revision: 1 });
    mocks.cachedQuota.mockResolvedValue(null);
    const view = await mount(fixture("codebuddy_oauth", "intl"));
    try {
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      const toggle = content.querySelector<HTMLButtonElement>('[role="switch"]')!;
      expect(toggle.disabled).toBe(false);
      expect(toggle.getAttribute("aria-checked")).toBe("true");
      expect(content.querySelector<HTMLInputElement>('input[type="time"]')?.value).toBe("09:00");
      expect(content.textContent).not.toContain(i18n.t("buddyOps.checkStatus"));
      expect(content.textContent).toContain(i18n.t("intlCheckin.clockPending"));
      expect(content.textContent).toContain(i18n.t("intlCheckin.discover"));
      expect(mocks.setCheckinPolicy).not.toHaveBeenCalled();
      await act(async () => toggle.click());
      await vi.waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("false"));
      expect(content.textContent).toContain(i18n.t("workBuddyCheckin.disabled"));
      expect(mocks.setCheckinPolicy).toHaveBeenCalledExactlyOnceWith("buddy-account", 1, 0, false, "09:00");
      expect(mocks.runCheckin).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it.each(["Asia/Tokyo", ""])("separates CodeBuddy status from its schedule and accepts a single manual run (zone %s)", async (timezone) => {
    const eligible = { ...account("codebuddy_oauth", "intl"), buddy: {
      site: "intl" as const, checkinGuide: true, checkinSupported: true,
    } };
    mocks.accounts = [eligible, { ...eligible, id: "other" }];
    const verified = { ...initialCheckin, international: true, bound: true, automaticSupported: true,
      timezone, scheduleTimezone: timezone || "Asia/Shanghai", enabled: false, effectiveEnabled: false,
      lastResult: { status: "unconfirmed", atMs: Date.now(), message: "not_checked_in" } };
    const enabled = { ...verified, enabled: true, effectiveEnabled: true, revision: 1, time: "10:25" };
    const cached = (limits: number[]) => ({
      authProvider: "codebuddy_oauth", accountId: "buddy-account", authIdentityGeneration: 1,
      quota: { success: true, tiers: limits.map((limit, i) => ({
        name: "codebuddy_package_" + (i + 1), label: "Grant " + (i + 1),
        used: i === 0 ? 3 : 0, limit, unit: "credits",
      })) },
    });
    mocks.cachedQuota.mockResolvedValueOnce(cached([100, 50])).mockResolvedValue(cached([100, 50, 25]));
    mocks.getCheckin.mockResolvedValue(verified);
    mocks.runCheckin.mockResolvedValueOnce({
      ...enabled, todayCheckedIn: true,
      lastResult: { status: "success", atMs: Date.now(), message: "checked_in", receipt: { source: "submit", credit: 25 } },
    });
    mocks.setCheckinPolicy.mockResolvedValue(enabled);
    const view = await mount(fixture("codebuddy_oauth", "cn"));
    try {
      expect(mocks.getCheckin).toHaveBeenCalledExactlyOnceWith("buddy-account", 1, expect.any(AbortSignal));
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      const button = (key: string) => Array.from(content.querySelectorAll("button")).find(b => b.textContent === i18n.t(key))!;
      const toggle = content.querySelector<HTMLButtonElement>('[role="switch"]')!;
      expect(toggle.disabled).toBe(false);
      expect(toggle.getAttribute("aria-checked")).toBe("false");
      expect(button("workBuddyCheckin.now").disabled).toBe(false);
      expect(button("buddyOps.checkStatus")).toBeUndefined();
      expect(content.textContent).toContain(i18n.t("workBuddyCheckin.disabled"));
      expect(content.textContent).toContain(i18n.t("intlCheckin.risk"));
      expect(content.textContent).toContain(i18n.t("intlCheckin.desktop"));
      expect(content.textContent).not.toContain(i18n.t("buddyOps.title"));
      expect(content.querySelectorAll("table")).toHaveLength(1);
      await vi.waitFor(() => expect(content.textContent).toContain("3/150 credits"));
      expect(content.textContent).not.toContain("Grant 1");
      expect(mocks.runCheckin).not.toHaveBeenCalled();
      expect(mocks.setCheckinPolicy).not.toHaveBeenCalled();
      expect(content.textContent).toContain(timezone || i18n.t("intlCheckin.localClock"));
      if (!timezone) expect(content.textContent).toContain(i18n.t("intlCheckin.localClockHint"));
      expect(content.textContent).toContain(i18n.t("intlCheckin.unchecked"));
      const time = content.querySelector<HTMLInputElement>('input[type="time"]')!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(time, "10:25");
        time.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => toggle.click());
      await vi.waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("true"));
      expect(mocks.setCheckinPolicy).toHaveBeenCalledExactlyOnceWith("buddy-account", 1, 0, true, "10:25");
      expect(mocks.runCheckin).not.toHaveBeenCalled();
      await act(async () => button("workBuddyCheckin.now").click());
      await vi.waitFor(() => expect(content.textContent).toContain("25 credits"));
      await vi.waitFor(() => expect(content.textContent).toContain("3/175 credits"));
      expect(mocks.cachedQuota).toHaveBeenCalledTimes(2);
      expect(mocks.runCheckin).toHaveBeenCalledExactlyOnceWith("buddy-account", 1);
      expect(button("workBuddyCheckin.now").disabled).toBe(true);
      expect(mocks.refreshQuota).not.toHaveBeenCalled();
      expect(mocks.upsert).not.toHaveBeenCalled();
      const select = Array.from(view.container.querySelectorAll("select")).find(s => s.value === "buddy-account")!;
      await act(async () => {
        select.value = "other";
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(view.container.querySelector("#bundle-card-account-ops")).toBeNull();
      expect(mocks.getCheckin).toHaveBeenCalledTimes(1);
    } finally { await view.close(); }
  });

  it("retains the read-only guide for a saved binding on a server without check-in support", async () => {
    const eligible = { ...account("codebuddy_oauth", "intl"), buddy: { site: "intl" as const, checkinGuide: true } };
    mocks.accounts = [eligible, { ...eligible, id: "unsaved" }];
    mocks.cachedQuota.mockResolvedValue(null);
    mocks.refreshQuota.mockResolvedValue({
      authProvider: "codebuddy_oauth", accountId: "buddy-account", authIdentityGeneration: 1,
      nextRefreshAt: Date.now() + 60_000,
      quota: { success: true, buddyPlan: { name: "Pro+ Plan Subscription" }, queriedAt: Date.now(), tiers: [
        { name: "codebuddy_package_1", label: "International Bonus", used: 1, limit: 75, unit: "credits" },
        { name: "codebuddy_package_2", label: "International Bonus", used: 0, limit: 75, unit: "credits" },
      ] },
    });
    const view = await mount(fixture("codebuddy_oauth", "cn"));
    try {
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      expect(ops.textContent).toContain(i18n.t("intlCheckin.title"));
      expect(mocks.cachedQuota).not.toHaveBeenCalled();
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      await vi.waitFor(() => expect(content.textContent).toContain(i18n.t("subscription.workBuddyCreditsUnavailable")));
      expect(mocks.cachedQuota).toHaveBeenCalledWith("codebuddy_oauth", "buddy-account", undefined, undefined, 1);
      expect(mocks.refreshQuota).not.toHaveBeenCalled();
      expect(content.querySelector("a")?.href).toMatch(/^https:\/\/www\.codebuddy\.ai\/docs\/(zh\/)?ide\/Account\/check-in-credits$/);
      expect(content.querySelector('[role="switch"], input, [data-account-checkin]')).toBeNull();
      expect(Array.from(content.querySelectorAll("tbody tr")).map(row =>
        Array.from(row.children).map(cell => cell.textContent))).toEqual([
        ["Free", "25", "+50", "+50", "+100"], ["Pro", "50", "+100", "+100", "+100"],
        ["Pro+", "100", "+100", "+100", "+100"], ["Ultra", "200", "+100", "+100", "+100"],
      ]);
      const button = content.querySelector<HTMLButtonElement>("button")!;
      expect(button.textContent).toContain(i18n.t("intlCheckin.refresh"));
      await act(async () => button.click());
      await vi.waitFor(() => expect(content.textContent).toContain("1/150 credits"));
      expect(content.textContent).not.toContain("International Bonus");
      expect(content.textContent).not.toContain("1/75 credits");
      expect(button.disabled).toBe(false);
      expect(content.querySelector('tr[aria-current="true"] th')?.textContent).toBe("Pro+");
      expect(mocks.refreshQuota).toHaveBeenCalledExactlyOnceWith("codebuddy_oauth", "buddy-account", "codebuddy_oauth",
        undefined, undefined, true, 1);
      expect(mocks.runCheckin).not.toHaveBeenCalled();
      expect(mocks.getCheckin).not.toHaveBeenCalled();
      expect(mocks.setCheckinPolicy).not.toHaveBeenCalled();
      expect(view.save().disabled).toBe(true);
      const select = Array.from(view.container.querySelectorAll("select")).find(s => s.value === "buddy-account")!;
      await act(async () => {
        select.value = "unsaved";
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(view.container.querySelector("#bundle-card-account-ops")).toBeNull();
      expect(mocks.cachedQuota).toHaveBeenCalledTimes(1);
    } finally { await view.close(); }
  });

  it.each([
    { site: "intl", checkinGuide: undefined, generation: 1 },
    { site: "intl", checkinGuide: true, generation: 2 },
    { site: "cn", checkinGuide: true, generation: 1 },
  ] as const)("requires the exact site, eligibility and saved identity for CodeBuddy %o", async ({ site, checkinGuide, generation }) => {
    mocks.accounts = [{ ...account("codebuddy_oauth", site), authIdentityGeneration: generation, buddy: { site, checkinGuide } }];
    const view = await mount(fixture("codebuddy_oauth", "intl"));
    try {
      expect(view.container.querySelector("#bundle-card-account-ops")).toBeNull();
      expect(mocks.cachedQuota).not.toHaveBeenCalled();
      expect(mocks.refreshQuota).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("rejects credits from a mismatched identity without surfacing private diagnostics", async () => {
    mocks.accounts = [{ ...account("codebuddy_oauth", "intl"), buddy: { site: "intl", checkinGuide: true } }];
    const foreign = { authProvider: "codebuddy_oauth", accountId: "buddy-account", authIdentityGeneration: 22,
      quota: { success: true, tiers: [{ name: "codebuddy_package_1", label: "private-credits" }] } };
    mocks.cachedQuota.mockResolvedValue(foreign);
    mocks.refreshQuota.mockResolvedValue({ ...foreign, authProvider: "workbuddy_oauth", authIdentityGeneration: 1 });
    const view = await mount(fixture("codebuddy_oauth"));
    try {
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      await vi.waitFor(() => expect(content.textContent).toContain(i18n.t("intlCheckin.error")));
      await act(async () => content.querySelector<HTMLButtonElement>("button")!.click());
      await vi.waitFor(() => expect(mocks.refreshQuota).toHaveBeenCalledTimes(1));
      expect(content.textContent).not.toContain("private-credits");
      expect(content.textContent).not.toContain("Unexpected quota provider");
    } finally { await view.close(); }
  });

  it.each(["reauthorize", "backoff"] as const)("keeps the guide while refresh is unavailable (%s)", async reason => {
    mocks.accounts = [{ ...account("codebuddy_oauth", "intl"), requiresReauthorization: reason === "reauthorize",
      buddy: { site: "intl", checkinGuide: true } }];
    mocks.cachedQuota.mockResolvedValue({
      authProvider: "codebuddy_oauth", accountId: "buddy-account", authIdentityGeneration: 1,
      nextRefreshAt: reason === "backoff" ? Date.now() + 60_000 : null,
      quota: { success: false, tiers: [] },
    });
    const view = await mount(fixture("codebuddy_oauth"));
    try {
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      await vi.waitFor(() => expect(content.textContent).toContain(i18n.t("subscription.workBuddyCreditsUnavailable")));
      expect(content.querySelector<HTMLButtonElement>("button")?.disabled).toBe(true);
      expect(content.textContent).toContain(i18n.t("intlCheckin.desktop"));
      expect(mocks.refreshQuota).not.toHaveBeenCalled();
      expect(mocks.getCheckin).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("does not republish a late credit refresh into the editor after identity replacement", async () => {
    const eligible = { ...account("codebuddy_oauth", "intl"), buddy: { site: "intl" as const, checkinGuide: true } };
    mocks.accounts = [eligible];
    mocks.cachedQuota.mockResolvedValue(null);
    let finish!: (value: unknown) => void;
    mocks.refreshQuota.mockImplementation(() => new Promise(resolve => { finish = resolve; }));
    const view = await mount(fixture("codebuddy_oauth"));
    try {
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      await act(async () => ops.click());
      const content = document.getElementById(ops.getAttribute("aria-controls")!)!;
      const button = content.querySelector<HTMLButtonElement>("button")!;
      await vi.waitFor(() => expect(button.disabled).toBe(false));
      await act(async () => button.click());
      await vi.waitFor(() => expect(button.disabled).toBe(true));
      mocks.accounts = [{ ...eligible, authIdentityGeneration: 2 }];
      await view.render();
      expect(ops.isConnected).toBe(false);
      await act(async () => finish({ authProvider: "codebuddy_oauth", accountId: eligible.id, authIdentityGeneration: 1,
        quota: { success: true, tiers: [{ name: "codebuddy_package_1", label: "previous snapshot" }] } }));
      expect(view.container.textContent).not.toContain("previous snapshot");
      expect(view.container.querySelector("#bundle-card-account-ops")).toBeNull();
      expect(mocks.refreshQuota).toHaveBeenCalledTimes(1);
    } finally { await view.close(); }
  });

  it("hides check-in for domestic CodeBuddy without querying or signing in", async () => {
    mocks.accounts = [account("codebuddy_oauth", "cn")];
    const view = await mount(fixture("codebuddy_oauth"));
    try {
      expect(view.container.querySelector("#bundle-card-account-ops, [data-account-checkin]")).toBeNull();
      expect(mocks.getCheckin).not.toHaveBeenCalled();
      expect(mocks.runCheckin).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("respects an unsupported WorkBuddy response even when the new-login preference is China", async () => {
    mocks.accounts = [account("workbuddy_oauth", "intl")];
    mocks.getCheckin.mockResolvedValue({ ...initialCheckin, supported: false, reason: "unsupported_site" });
    const view = await mount(fixture("workbuddy_oauth", "cn"));
    try {
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
      expect(ops.textContent).toContain(i18n.t("workBuddyCheckin.unsupported"));
      await act(async () => ops.click());
      expect(view.container.querySelector("[data-account-checkin]")).toBeNull();
      expect(Array.from(view.container.querySelectorAll("button"))
        .some((button) => button.textContent === i18n.t("workBuddyCheckin.now"))).toBe(false);
      expect(mocks.runCheckin).not.toHaveBeenCalled();
      expect(mocks.setCheckinPolicy).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("does not apply check-in settings to an unsaved alternative account", async () => {
    mocks.accounts = [account("workbuddy_oauth", "cn"), { ...account("workbuddy_oauth", "cn"), id: "alternative" }];
    const view = await mount(fixture("workbuddy_oauth"));
    try {
      await act(async () => view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!.click());
      expect(view.container.querySelector("[data-account-checkin]")).not.toBeNull();
      const select = Array.from(view.container.querySelectorAll("select")).find((s) => s.value === "buddy-account")!;
      await act(async () => {
        select.value = "alternative";
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      expect(view.container.textContent).toContain(i18n.t("workBuddyCheckin.saveBinding"));
      expect(view.container.querySelector("[data-account-checkin]")).toBeNull();
      expect(mocks.getCheckin).not.toHaveBeenCalledWith("alternative", 1, expect.anything());
    } finally { await view.close(); }
  });

  it("explains a stale account binding without operating on its replacement", async () => {
    mocks.accounts = [{ ...account("workbuddy_oauth", "cn"), authIdentityGeneration: 2 }];
    const view = await mount(fixture("workbuddy_oauth"));
    try {
      expect(view.container.textContent).toContain(i18n.t("workBuddyCheckin.bindingUnavailable"));
      expect(mocks.getCheckin).not.toHaveBeenCalled();
      expect(mocks.runCheckin).not.toHaveBeenCalled();
    } finally { await view.close(); }
  });
});

describe.each(["workbuddy_oauth", "codebuddy_oauth"] as const)("%s login site", (product) => {
  it("skips discovery while revoked and reauthorizes the saved account on its actual site", async () => {
    mocks.accounts = [{ ...account(product, "cn"), requiresReauthorization: true }];
    mocks.start.mockResolvedValue({ device_code: "repair", verification_uri: "https://example.invalid", expires_in: 60 });
    mocks.poll.mockRejectedValue(new HttpResponseError("Different account", 409, { code: "provider_reauthorization_mismatch" }));
    const view = await mount(fixture(product, "intl"));
    try {
      const connection = view.container.querySelector("section[aria-labelledby=bundle-card-connection]")!;
      expect(connection.textContent).toContain(i18n.t("accountRepair.invalid"));
      expect(connection.querySelector(".bg-green-700")).toBeNull();
      const add = Array.from(connection.querySelectorAll("button"))
        .find(button => button.textContent === i18n.t("accountAuth.addAnotherAccount"));
      expect(add?.classList.contains("border-input")).toBe(true);
      await visitSection(view.container, "models");
      expect(mocks.models).not.toHaveBeenCalled();
      if (product === "workbuddy_oauth") {
        const ops = view.container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
        expect(ops.getAttribute("aria-expanded")).toBe("false");
        expect(ops.textContent).toContain(i18n.t("workBuddyCheckin.pausedAuth"));
      }
      const repair = Array.from(view.container.querySelectorAll("button"))
        .find((button) => button.textContent === i18n.t("accountRepair.login"))!;
      await act(async () => repair.click());
      expect(mocks.start.mock.lastCall?.[0]).toBe(product);
      expect(mocks.start.mock.lastCall?.slice(5)).toEqual(["cn", "buddy-account", 1]);
      expect(mocks.poll).toHaveBeenCalled();
      expect(view.selector().value).toBe("intl");
      expect(view.container.textContent).toContain(i18n.t("accountRepair.mismatch", { account: "Fixture Account" }));
      expect(view.save().disabled).toBe(true);
      expect(mocks.upsert).not.toHaveBeenCalled();
      mocks.accounts = [account(product, "cn")];
      await view.render();
      expect(mocks.models).toHaveBeenCalledTimes(1);
      expect(view.container.textContent).not.toContain(i18n.t("accountRepair.login"));
      expect(view.selector().value).toBe("intl");
    } finally { await view.close(); }
  });

  it("marks site-only edits dirty, retains a failed save, then saves and reopens the selected site", async () => {
    mocks.accounts = [account(product, "cn")];
    const bundle = fixture(product, "intl");
    const view = await mount(bundle);
    const saved = { ...bundle, buddyLoginSite: "cn" as const, revision: 2 };
    try {
      expect(view.selector().value).toBe("intl");
      expect(view.save().disabled).toBe(true);
      await choose(view.selector(), "cn");
      expect(view.save().disabled).toBe(false);
      mocks.get.mockResolvedValue(bundle);
      mocks.upsert.mockRejectedValueOnce(new HttpResponseError("offline", 503));
      await act(async () => view.save().click());
      expect(view.selector().value).toBe("cn");
      expect(mocks.saved).not.toHaveBeenCalled();
      mocks.upsert.mockResolvedValueOnce(saved);
      await act(async () => view.save().click());
      expect(mocks.upsert.mock.lastCall?.[0]).toMatchObject({ buddyLoginSite: "cn", expectedRevision: 1,
        managedAccount: { accountId: "buddy-account", authIdentityGeneration: 1 } });
      expect(mocks.saved).toHaveBeenCalled();
      expect(view.save().disabled).toBe(true);
    } finally { await view.close(); }
    const reopened = await mount(saved);
    try { expect(reopened.selector().value).toBe("cn"); expect(reopened.save().disabled).toBe(true); }
    finally { await reopened.close(); }
    expect(toProviderBundleWriteDraft(duplicateProviderBundleDraft(saved)).buddyLoginSite).toBe("cn");
  });

  it("derives legacy defaults without dirtying and keeps a manual choice when account data arrives late", async () => {
    const view = await mount(fixture(product));
    const locale = product === "workbuddy_oauth" ? "workBuddyOauth" : "codeBuddyOauth";
    try {
      expect(view.selector().value).toBe("intl");
      expect(view.save().disabled).toBe(true);
      mocks.accounts = [account(product, "cn")]; await view.render();
      expect(view.selector().value).toBe("cn");
      expect(view.container.textContent).toContain(i18n.t(`${locale}.boundAccountSite`, { site: i18n.t(`${locale}.cnSite`) }));
      expect(view.save().disabled).toBe(true);
      await choose(view.selector(), "intl");
      mocks.accounts = [{ ...account(product, "cn"), displayName: "Late account result" }]; await view.render();
      expect(view.selector().value).toBe("intl");
      expect(view.save().disabled).toBe(false);
      mocks.accounts = [{ ...account(product, "cn"), authIdentityGeneration: 2 }]; await view.render();
      expect(view.container.textContent).toContain(i18n.t(`${locale}.boundAccountSite`, { site: i18n.t(`${locale}.unknownSite`) }));
      expect(view.selector().value).toBe("intl");
    } finally { await view.close(); }
  });

  it("pins the chosen site through login start/polling and locks import until cancellation", async () => {
    mocks.accounts = [account(product, "cn")];
    let finish!: (value: unknown) => void;
    mocks.start.mockReturnValue(new Promise((resolve) => { finish = resolve; }));
    const view = await mount(fixture(product));
    try {
      const login = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent?.includes(i18n.t("accountAuth.addAnotherAccount")))!;
      await act(async () => login.click());
      expect(mocks.start.mock.lastCall?.[5]).toBe("cn");
      expect(view.selector().disabled).toBe(true);
      expect(view.container.querySelector<HTMLTextAreaElement>("details textarea")!.disabled).toBe(true);
      mocks.accounts = [account(product, "intl")]; await view.render();
      expect(view.selector().value).toBe("cn");
      await act(async () => finish({ device_code: "site-flow", flow: "browser", site: "cn",
        verification_uri: "https://example.invalid/login", expires_in: 60, interval: 1 }));
      expect(view.selector().disabled).toBe(true);
      const cancel = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("common.cancel"))!;
      await act(async () => cancel.click());
      expect(mocks.cancel).toHaveBeenCalledWith(product, "site-flow");
      expect(view.selector().disabled).toBe(false);
      expect(view.selector().value).toBe("intl");
    } finally { await view.close(); }
  });

  it("uses the saved preference for import preview and apply while locking login and site changes", async () => {
    mocks.accounts = [account(product, "intl")];
    let finish!: (value: unknown) => void;
    mocks.importCredentials.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    const view = await mount(fixture(product, "cn"));
    const locale = product === "workbuddy_oauth" ? "workBuddyOauth" : "codeBuddyOauth";
    const payload = { accessToken: "fixture-import", uid: "fixture-uid" };
    try {
      const textarea = view.container.querySelector<HTMLTextAreaElement>("details textarea")!;
      const importButton = () => view.container.querySelector<HTMLButtonElement>("details button")!;
      const login = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent === i18n.t("accountAuth.addAnotherAccount"))!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, JSON.stringify(payload));
        textarea.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => importButton().click());
      expect(mocks.importCredentials).toHaveBeenCalledWith(product, "cn", payload, true);
      expect(view.selector().disabled).toBe(true);
      expect(textarea.disabled).toBe(true);
      expect(login.disabled).toBe(true);
      await act(async () => login.click());
      expect(mocks.start).not.toHaveBeenCalled();
      await act(async () => finish({ preview: true, accounts: [{ id: "buddy-account" }] }));
      expect(view.selector().disabled).toBe(false);
      expect(view.selector().value).toBe("cn");
      expect(importButton().textContent).toBe(i18n.t(`${locale}.applyImport`, { count: 1 }));
      mocks.importCredentials.mockResolvedValueOnce({ preview: false, accounts: [{ id: "buddy-account" }] });
      await act(async () => importButton().click());
      expect(mocks.importCredentials).toHaveBeenLastCalledWith(product, "cn", payload, false);
      expect(textarea.value).toBe("");
      expect(view.selector().value).toBe("cn");
    } finally { await view.close(); }
  });

  it("unlocks the site after an immediately rejected login, including repeated failures", async () => {
    mocks.accounts = [account(product, "cn")];
    mocks.start.mockRejectedValue(new Error("fixture login failure"));
    const view = await mount(fixture(product));
    try {
      const login = () => Array.from(view.container.querySelectorAll<HTMLButtonElement>("button"))
        .find((button) => button.textContent?.includes(i18n.t("accountAuth.addAnotherAccount")))!;
      for (let attempt = 0; attempt < 2; attempt += 1) {
        await act(async () => login().click());
        await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
        expect(mocks.start).toHaveBeenCalledTimes(attempt + 1);
        expect(view.selector().disabled).toBe(false);
        expect(view.container.querySelector<HTMLTextAreaElement>("details textarea")!.disabled).toBe(false);
      }
    } finally { await view.close(); }
  });

  it("keeps a derived site fixed during import and clears the preview if the bound account's site changes", async () => {
    mocks.accounts = [account(product, "cn")];
    let finish!: (value: unknown) => void;
    mocks.importCredentials.mockReturnValue(new Promise((resolve) => { finish = resolve; }));
    const view = await mount(fixture(product));
    try {
      const textarea = view.container.querySelector<HTMLTextAreaElement>("details textarea")!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "{}");
        textarea.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => view.container.querySelector<HTMLButtonElement>("details button")!.click());
      mocks.accounts = [account(product, "intl")]; await view.render();
      expect(view.selector().value).toBe("cn");
      expect(view.selector().disabled).toBe(true);
      await act(async () => finish({ preview: true, accounts: [{ id: "preview" }] }));
      expect(view.selector().value).toBe("intl");
      expect(textarea.value).toBe("");
      expect(view.container.querySelector<HTMLButtonElement>("details button")!.disabled).toBe(true);
      expect(view.save().disabled).toBe(true);
    } finally { await view.close(); }
  });
});

it("ignores a late import result after leaving a product and returning to the same site", async () => {
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const selectAccount = vi.fn();
  client.setQueryData(["account-capabilities"], ["workbuddy_oauth", "codebuddy_oauth"].map((providerType) => ({
    providerType, inferenceBindingSupported: true, credentialOwnership: "managed_account",
    deprecatedForInference: false, supportsStartLogin: true, supportsImport: true,
  })));
  const render = async (product: BuddyProviderType) => {
    mocks.accounts = [account(product, "cn")];
    await act(async () => root.render(<QueryClientProvider client={client}>
      <ManagedAccountSection providerType={product} selectedAccountId="buddy-account"
        selectedAccountGeneration={1} buddyLoginSite="cn" onAccountSelect={selectAccount} />
    </QueryClientProvider>));
  };
  let finish!: (value: unknown) => void;
  mocks.importCredentials.mockResolvedValueOnce({ preview: true, accounts: [{ id: "import-preview" }] })
    .mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  try {
    await render("workbuddy_oauth");
    const textarea = container.querySelector<HTMLTextAreaElement>("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "{}");
      textarea.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => container.querySelector<HTMLButtonElement>("details button")!.click());
    await act(async () => container.querySelector<HTMLButtonElement>("details button")!.click());
    expect(mocks.importCredentials).toHaveBeenLastCalledWith("workbuddy_oauth", "cn", {}, false);
    await render("codebuddy_oauth");
    await render("workbuddy_oauth");
    await act(async () => finish({ preview: false, accounts: [{ id: "late-import" }] }));
    expect(selectAccount).not.toHaveBeenCalled();
    expect(container.querySelector<HTMLTextAreaElement>("textarea")!.value).toBe("");
    expect(container.querySelector<HTMLButtonElement>("details button")!.disabled).toBe(true);
    expect(container.querySelector<HTMLSelectElement>("#workbuddy_oauth-login-site")!.disabled).toBe(false);
  } finally {
    await act(async () => root.unmount()); client.clear(); container.remove();
  }
});

describe("service account selection", () => {
  const product = "codebuddy_oauth";
  const busy = { ...account(product, "intl"), is_default: true };
  const spare = { ...account(product, "cn"), id: "spare", displayName: "Spare" };
  const saved = fixture(product);
  const extra = Array.from({ length: 4 }, (_, i) => ({ ...saved, id: "other-" + i, name: "Other " + i }));
  async function editor(mode: "create" | "edit" | "duplicate" | "picker", status: "pending" | "success" | "error" = "success") {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    client.setQueryData(["account-capabilities"], [{ providerType: product, inferenceBindingSupported: true,
      credentialOwnership: "managed_account", supportsStartLogin: true }]);
    const render = async (bundles = [saved], bundlesStatus = status, initialAccountId?: string) => {
      await act(async () => root.render(<QueryClientProvider client={client}>
        <ProviderBundleEditor bundle={mode === "edit" || mode === "duplicate" ? saved : undefined}
          duplicate={mode === "duplicate"} initialFamilyId={mode === "create" ? saved.familyId : undefined}
          bundles={bundles} bundlesStatus={bundlesStatus} initialAccountId={initialAccountId}
          onSaved={mocks.saved} onCancel={() => {}} />
      </QueryClientProvider>));
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
    };
    const select = () => container.querySelector<HTMLOptionElement>('option[value="buddy-account"]')!.closest("select")!;
    return { render, container, select, close: async () => {
      await act(async () => root.unmount());
      client.clear();
      container.remove();
    } };
  }

  it.each([
    ["busy default", [busy, spare], [saved], "success", undefined, spare.id],
    ["idle default", [spare, busy], [], "success", undefined, busy.id],
    ["requested", [busy, spare], [], "success", spare.id, spare.id],
    ["all busy", [busy], [saved], "success", undefined, busy.id],
    ["expired default", [{ ...busy, requiresReauthorization: true }, spare], [], "success", undefined, spare.id],
    ["only expired idle", [busy, { ...spare, requiresReauthorization: true }], [saved], "success", undefined, busy.id],
    ["unavailable", [busy, spare], [], "error", undefined, busy.id],
  ] as const)("chooses the initial account for %s", async (_, accounts, bundles, status, requested, expected) => {
    mocks.accounts = [...accounts];
    const view = await editor("create");
    try {
      await view.render([...bundles], status, requested);
      expect(view.select().value).toBe(expected);
      expect(view.container.textContent).not.toContain(i18n.t("accountAuth.logoutAll"));
      expect(view.container.textContent).not.toContain(i18n.t("providerBundle.unsaved"));
    } finally { await view.close(); }
  });

  it.each([false, true])("waits for services and respects a manual selection (manual=%s)", async manual => {
    mocks.accounts = [busy, spare];
    const view = await editor("create");
    try {
      await view.render([], "pending");
      expect(view.container.querySelector("#bundle-title")?.parentElement?.textContent).not.toContain(busy.displayName);
      if (manual) await act(async () => {
        const select = view.select();
        select.value = busy.id;
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
      await view.render();
      expect(view.select().value).toBe(manual ? busy.id : spare.id);
      expect(view.select().options[0].textContent).toContain(i18n.t("accounts.usedBy", { name: saved.name }));
      const link = Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === saved.name);
      expect(!!link).toBe(manual);
      if (manual) expect(link!.parentElement!.textContent).toContain(i18n.t("accounts.shared"));
    } finally { await view.close(); }
  });

  it.each(["edit", "duplicate"] as const)("keeps the binding for %s and excludes only the edited service", async mode => {
    mocks.accounts = [busy, spare];
    const view = await editor(mode);
    try {
      await view.render([saved, ...extra]);
      expect(view.select().value).toBe(busy.id);
      const count = mode === "edit" ? 4 : 5;
      expect(view.select().options[0].textContent).toContain(i18n.t("accounts.usedByMany", { count }));
      const links = Array.from(view.container.querySelectorAll("button")).filter(b => b.textContent?.startsWith("Other ") || b.textContent === saved.name);
      expect(links.map(b => b.textContent)).toEqual(mode === "edit" ? ["Other 0", "Other 1", "Other 2"] : ["Buddy", "Other 0", "Other 1"]);
      expect(view.container.textContent).toContain(i18n.t("accounts.another", { count: count - 3 }));
      await view.render();
      expect(view.container.textContent?.includes(i18n.t("accounts.shared"))).toBe(mode === "duplicate");
    } finally { await view.close(); }
  });

  it("counts only idle usable accounts in the picker", async () => {
    mocks.accounts = [busy, spare, { ...spare, id: "expired", requiresReauthorization: true }];
    const view = await editor("picker");
    try {
      await view.render();
      const hint = i18n.t("accounts.idle", { count: 1 });
      expect(Array.from(view.container.querySelectorAll("button")).filter(b => b.textContent?.includes(hint))
        .map(b => b.textContent)).toEqual([expect.stringContaining("CodeBuddy")]);
      await view.render([], "error");
      expect(view.container.textContent).not.toContain(hint);
    } finally { await view.close(); }
  });

  it("selects the login completed here even when an account was already selected", async () => {
    mocks.accounts = [busy];
    mocks.start.mockResolvedValue({ device_code: "flow", flow: "browser", verification_uri: "https://example.invalid", expires_in: 60, interval: 1 });
    mocks.poll.mockImplementationOnce(async () => { mocks.accounts = [busy, spare]; return spare; });
    const view = await editor("create");
    try {
      await view.render();
      const login = Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === i18n.t("accountAuth.addAnotherAccount"))!;
      await act(async () => login.click());
      await view.render();
      expect(view.select().value).toBe(spare.id);
    } finally { await view.close(); }
  });
});
