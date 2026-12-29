import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ProviderBundleUsage } from "@/types/usage";
import { repairError } from "@/lib/authBinding";
import type { ManagedAuthAccount, ManagedAuthProvider } from "@/lib/api/auth";
import type { ProviderBundleView } from "@/lib/api/providers";
import { useManagedAccountsQuery } from "@/lib/query/accounts";
import { WorkspaceScope } from "@/lib/workspaceScope";
import { AccountRepair } from "./AccountRepair";
import { ProviderBundleCard } from "./ProviderBundleCard";
import { savedManagedAccount } from "./bundleCard";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@/lib/runtime", async (original) => ({ ...await original<object>(), invokeCommand: invoke }));
vi.mock("@/components/providers/forms/BuddyCheckinControl", () => ({ BuddyCheckinControl: () => null }));
vi.mock("@/lib/query/providerHealth", () => ({ useProviderHealth: () => ({ data: {} }) }));
vi.mock("@/components/providers/ProviderHealthBadge", () => ({ ProviderHealthBadge: () => "old-health" }));
vi.mock("@/utils/providerMetaUtils", async (original) => ({
  ...await original<object>(), getProviderQuotaSource: () => "kimi_code",
}));
vi.mock("@/components/ManagedOauthQuotaFooter", () => ({ default: () => "old-quota" }));

let host: HTMLDivElement;
let root: Root;
let client: QueryClient;
const repair = vi.fn();
const noop = () => {};
const products = [
  "claude_oauth", "codex_oauth", "grok_oauth", "kimi_code", "github_copilot", "kiro_oauth",
  "amazon_q_oauth", "muse_oauth", "qoder_cosy", "devin_oauth", "trae_solo", "trae_raw_chat",
  "trae_raw_chat_intl", "workbuddy_oauth", "codebuddy_oauth",
] as const;

function fixture(provider: ManagedAuthProvider) {
  return {
    provider, id: "original", login: "Original", authIdentityGeneration: 7, requiresReauthorization: true,
    github_domain: "ghe.example.com", kiroLoginProvider: "github",
    qoder: { site: "cn", credentialRail: "cn_oauth" }, buddy: { site: "cn" },
  } as ManagedAuthAccount;
}

function View({ account, generation = 7, usage }: { account?: ManagedAuthAccount; generation?: number; usage?: ProviderBundleUsage }) {
  const { data } = useManagedAccountsQuery({ enabled: !account });
  const accounts = account ? [account] : data ?? [];
  const product = accounts[0]?.provider ?? "kimi_code";
  const authBinding = { source: "managed_account", authProvider: product, accountId: "original", authIdentityGeneration: generation };
  const bundle = {
    name: "Service", id: "test", enabledApps: ["codex"], supportedApps: ["codex"], testApp: "codex",
    familyId: product === "codex_oauth" ? "family.openai_oauth" : `family.${product}`,
    surfaces: Object.fromEntries(["claude", "codex", "gemini"].map(app => [app, { app, providerType: product, providerTypeId: product,
      provider: { name: "Service", id: "test", settingsConfig: {}, meta: { providerType: product, authBinding } } }])),
  } as ProviderBundleView;
  const bound = savedManagedAccount(bundle, accounts);
  return <>
    <ProviderBundleCard usage={usage} bundle={bundle} accounts={accounts} onEdit={noop} onRepair={repair} onClients={noop}
      onDelete={noop} onPrepareAccess={noop} onDiagnose={noop} onDuplicate={noop} />
    {bound && <AccountRepair bound={bound} />}
  </>;
}

async function render(account?: ManagedAuthAccount, generation = 7, locked = false) {
  await act(async () => root.render(<QueryClientProvider client={client}>
    <WorkspaceScope.Provider value={locked ? { role: "tenant", commands: new Set() } : { role: "owner", commands: null }}>
      <View account={account} generation={generation} />
    </WorkspaceScope.Provider>
  </QueryClientProvider>));
}
const card = () => host.querySelector("article")!;
function button(label: string, parent = "#bundle-card-repair") {
  return Array.from(host.querySelectorAll(parent + " button")).find(b => b.textContent === i18n.t(label)) as HTMLButtonElement | undefined;
}
async function click(label = "accountRepair.login", parent?: string) {
  const action = button(label, parent);
  expect(action?.disabled).toBe(false);
  await act(async () => action!.click());
}

beforeEach(async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  await i18n.changeLanguage("zh");
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  vi.clearAllMocks();
  invoke.mockImplementation(async command => {
    if (command === "auth_get_status") return { accounts: [] };
    if (command === "auth_start_login") return { device_code: "flow", verification_uri: "https://example.org", expires_in: 90, stage: "portal" };
    return null;
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  host.remove();
});

it.each(products)("repairs only the saved identity for %s", async product => {
  const account = fixture(product);
  await render({ ...account, requiresReauthorization: false });
  expect(card().textContent).toContain("old-quota");
  expect(card().textContent).toContain("old-health");
  expect(button("connection.connect", "article")).toBeDefined();
  expect(host.textContent).not.toContain(i18n.t("accountRepair.stopped"));
  await render(account, 6);
  expect(host.textContent).not.toContain(i18n.t("accountRepair.login"));
  await render(account);
  expect(card().textContent).toContain(i18n.t("accountRepair.stopped"));
  expect(card().textContent).not.toMatch(/old-quota|old-health/);
  expect(button("connection.connect", "article")).toBeUndefined();
  await click("accountRepair.login", "article");
  expect(repair).toHaveBeenCalledOnce();
  expect(host.querySelector("#bundle-card-repair")?.textContent).toContain("Original");
  if (product === "amazon_q_oauth") expect(host.textContent).toContain(i18n.t("accountRepair.amazon"));
  expect(button("accountRepair.login")?.classList.contains("bg-primary")).toBe(true);
  await click();
  const extra = product === "github_copilot" ? { githubDomain: account.github_domain }
    : product === "kiro_oauth" ? { kiroLoginProvider: "github" }
    : product === "qoder_cosy" ? { qoderSite: "cn" }
    : product.includes("buddy") ? { codeBuddySite: "cn" }
    : ["claude_oauth", "grok_oauth", "devin_oauth"].includes(product) ? { oauthFlowMode: "web_paste" } : {};
  expect(invoke).toHaveBeenCalledWith("auth_start_login", expect.objectContaining({
    authProvider: product, accountId: "original", authIdentityGeneration: 7, ...extra,
  }));
});

it("uses the saved Kiro organization login", async () => {
  await render({ ...fixture("kiro_oauth"), kiroOrganization: true });
  expect(button("accountRepair.login")?.classList.contains("bg-primary")).toBe(true);
  await click();
  expect(invoke).toHaveBeenCalledWith("auth_start_login", expect.objectContaining({
    kiroLoginProvider: "organization", accountId: "original", authIdentityGeneration: 7,
  }));
});

it("shows only status to read-only tenants and points credential imports to connection settings", async () => {
  await render(fixture("kimi_code"), 7, true);
  expect(card().textContent).toContain(i18n.t("accountRepair.stopped"));
  expect(host.textContent).not.toContain(i18n.t("accountRepair.login"));
  for (const product of ["claude_oauth", "muse_web", "qoder_cosy"] as const) {
    await render({ ...fixture(product), canReauthorize: false });
    expect(host.querySelector('#bundle-card-repair a[href="#bundle-card-connection"]')).toBeTruthy();
    expect(button("accountRepair.login")).toBeUndefined();
  }
});

it("allows retry after mismatch, expiry and cancellation and clears both warnings on success", async () => {
  let account = fixture("kimi_code");
  const poll = vi.fn()
    .mockRejectedValueOnce({ code: "provider_reauthorization_mismatch" })
    .mockRejectedValueOnce({ code: "provider_oauth_flow_expired" })
    .mockResolvedValueOnce(null)
    .mockImplementationOnce(async () => (account = { ...account, requiresReauthorization: false }));
  const invalidate = vi.spyOn(client, "invalidateQueries");
  invoke.mockImplementation(async command => {
    if (command === "auth_list_accounts") return [account];
    if (command === "auth_get_status") return { accounts: [account] };
    if (command === "auth_poll_for_account") return poll();
    return { device_code: "flow", verification_uri: "https://example.org", expires_in: 90 };
  });
  client.setQueryData(["managed-auth-accounts"], [account]);
  await render();
  await click();
  expect(host.textContent).toContain(i18n.t("accountRepair.mismatch", { account: "Original" }));
  await click();
  expect(host.textContent).toContain(i18n.t("accountRepair.expired"));
  await click();
  await click("common.cancel");
  expect(host.textContent).toContain(i18n.t("accountRepair.cancelled"));
  await click();
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)); });
  expect(host.querySelector("#bundle-card-repair")).toBeNull();
  expect(card().textContent).not.toContain(i18n.t("accountRepair.stopped"));
  expect(button("connection.connect", "article")).toBeDefined();
  for (const queryKey of [["managed-auth-accounts"], ["provider-bundles"], ["providerHealth"], ["kimi_code", "quota"]]) {
    expect(invalidate).toHaveBeenCalledWith({ queryKey });
  }
});

it("prefers localized error codes over conflicting login messages", () => {
  const account = fixture("kimi_code");
  for (const [code, key] of [
    ["provider_rate_limited", "buddyAuth.rateLimited"],
    ["provider_upstream_unavailable", "buddyAuth.unavailable"],
    ["provider_access_denied", "buddyAuth.accessDenied"],
    ["provider_reauthorization_required", "buddyAuth.required"],
    ["provider_oauth_flow_expired", "accountRepair.expired"],
  ]) {
    const error = Object.assign(new Error("Login cancelled or expired"), { code });
    expect(repairError(error, account)).toBe(i18n.t(key));
  }
});

it("shows unknown login reasons without misclassifying missing accounts", () => {
  const account = fixture("kimi_code");
  for (const reason of ["account not found", "connection refused"]) {
    const expected = i18n.t("accountRepair.failedWithReason", { reason });
    expect(repairError(new Error(reason), account)).toBe(expected);
    expect(repairError(reason, account)).toBe(expected);
  }
  const message = "request cancelled after deadline expired";
  expect(repairError({ code: "unknown", message }, account))
    .toBe(i18n.t("accountRepair.failedWithReason", { reason: message }));
  expect(repairError(new Error("Login canceled"), account)).toBe(i18n.t("accountRepair.cancelled"));
  expect(repairError(new Error("Device flow expired"), account)).toBe(i18n.t("accountRepair.expired"));
});

it("uses the generic login failure for absent or sensitive reasons", () => {
  for (const error of [undefined, {}, new Error("  "), "state mismatch: expected private", "access_token=fixture"]) {
    expect(repairError(error, fixture("kimi_code"))).toBe(i18n.t("accountRepair.failed"));
  }
});

it("provides repair messages in all four languages", async () => {
  for (const language of ["zh", "zh-TW", "en", "ja"]) {
    const { default: messages } = await import(`@/i18n/server-locales/${language}.json`);
    for (const key of "stopped invalid login hint amazon credentials connection mismatch expired cancelled failed".split(" ")) {
      expect(messages.accountRepair[key]?.trim()).toBeTruthy();
    }
    expect(messages.accountRepair.failedWithReason).toContain("{{reason}}");
    expect(messages.subscription.expiredHint).not.toContain("{{tool}}");
  }
});

it("prioritizes expired sign-in over a traffic warning but keeps request counts", async () => {
  const usage = { metrics: { requestCount: 8, failureCount: 8 },
    surfaces: [{ app: "codex", failing: { count: 8, reason: "auth", lastAtMs: Date.now() } }] } as ProviderBundleUsage;
  await act(async () => root.render(<QueryClientProvider client={client}>
    <View usage={usage} account={fixture("kimi_code")} />
  </QueryClientProvider>));
  expect(card().textContent).toContain("8 次失败");
  expect(card().textContent).toContain(i18n.t("accountRepair.stopped"));
  expect(card().textContent).not.toContain(i18n.t("usage.traffic.badge"));
  expect(card().textContent).not.toContain(i18n.t("usage.traffic.view"));
});
