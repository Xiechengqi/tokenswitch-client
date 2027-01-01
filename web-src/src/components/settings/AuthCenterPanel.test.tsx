import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeBuddySite, ManagedAuthAccount } from "@/lib/api/auth";
import { providersApi, type BuddyProviderType } from "@/lib/api/providers";
import type { AccountManagerCapability } from "@/lib/server-legacy-api";
import { SERVER_DEFAULT_SETTINGS } from "@/lib/serverDefaultSettings";
import { oauthQuotaAccountKey } from "@/lib/query/oauthQuotaKeys";
import { getIconUrl } from "@/icons/extracted";
import i18n from "@/i18n";
import { ManagedAccountSection } from "@/components/providers/forms/ManagedAccountSection";
import { AccountServices } from "@/components/providers/forms/AccountUsage";
import { OpenAccountService } from "@/components/providers/forms/useAccountRemoval";
import { HttpResponseError } from "@/lib/runtime";
import { familyLabel, filterFamilies } from "@/server/providers/bundles/familyCatalog";
import { profileById, providerRegistry } from "@/server/providerRegistry";
import { managedAuthProvidersMatch } from "@/lib/authBinding";
import { AuthCenterPanel } from "./AuthCenterPanel";

const mocks = vi.hoisted(() => ({
  loadCapabilities: vi.fn(), start: vi.fn(), poll: vi.fn(), cancel: vi.fn(),
  importCredentials: vi.fn(), listAccounts: vi.fn(), setDefault: vi.fn(),
  create: vi.fn(), success: vi.fn(), edit: vi.fn(), remove: vi.fn(), logout: vi.fn(), saveSettings: vi.fn(), error: vi.fn(),
  accounts: [] as ManagedAuthAccount[],
}));
vi.mock("sonner", () => ({ toast: { error: mocks.error, success: mocks.success } }));
vi.mock("@/lib/server-legacy-api", async (original) => ({
  ...await original<object>(), loadAccountCapabilities: mocks.loadCapabilities,
}));
vi.mock("@/lib/api/auth", async (original) => ({
  ...await original<object>(), authImportBuddyCredentials: mocks.importCredentials,
  authListAccounts: mocks.listAccounts,
}));
vi.mock("@/lib/api", async (original) => ({
  ...await original<object>(),
  settingsApi: { get: async () => SERVER_DEFAULT_SETTINGS, saveQuotaPreferences: mocks.saveSettings },
  authApi: {
    authGetStatus: async (provider: string) => ({
      provider, authenticated: mocks.accounts.some((account) => account.provider === provider),
      default_account_id: mocks.accounts.find((account) => account.provider === provider && account.is_default)?.id ?? null,
      accounts: mocks.accounts.filter((account) => account.provider === provider),
    }),
    authStartLogin: mocks.start, authPollForAccount: mocks.poll,
    authCancelLogin: mocks.cancel, authSetDefaultAccount: mocks.setDefault,
    authRemoveAccount: mocks.remove, authLogout: mocks.logout,
  },
}));

// Use native select events in jsdom; viewport and Radix pointer checks remain
// manual. The real AuthCenter, Buddy section, account hook and Accordion run.
vi.mock("@/components/ui/select", async () => {
  const React = await import("react");
  const SelectTrigger = () => null;
  return {
    Select: ({ children, value, onValueChange, disabled }: {
      children: React.ReactNode; value?: string; disabled?: boolean;
      onValueChange?: (value: string) => void;
    }) => {
      const trigger = React.Children.toArray(children).find((child) => React.isValidElement(child) && child.type === SelectTrigger);
      const props = React.isValidElement<Record<string, unknown>>(trigger) ? trigger.props : {};
      return <select {...props} value={value ?? ""} disabled={disabled}
        onChange={(event) => onValueChange?.(event.target.value)}>{children}</select>;
    },
    SelectTrigger, SelectValue: () => null,
    SelectContent: ({ children }: { children: React.ReactNode }) => <>{children}</>,
    SelectItem: ({ value, children }: { value: string; children: React.ReactNode }) => <option value={value}>{children}</option>,
  };
});

function capability(providerType: string, overrides: Partial<AccountManagerCapability> = {}): AccountManagerCapability {
  return {
    providerType, manager: "manual_token_store_with_native_refresh", managerKind: "native_oauth",
    support: "manual_token_store", status: "native_login_refresh",
    loginFlows: [{ kind: "browser_oauth", supportsCallback: false, supportsPoll: true, supportsCancel: true }],
    supportsStartLogin: true, supportsCallback: false, supportsImport: true, supportsDelete: true,
    supportsRefresh: true, supportsQuota: true, supportsRefreshPlan: true, supportsCachedQuota: true,
    supportsLiveQuotaRefresh: true, refreshCapability: "provider_dynamic", quotaCapability: "live_refresh",
    credentialOwnership: "managed_account", inferenceBindingSupported: true, deprecatedForInference: false,
    migrationTarget: null, subscriptionExpiryCapability: "automatic", ...overrides,
  };
}

function account(product: BuddyProviderType, site: CodeBuddySite, suffix: string = site): ManagedAuthAccount {
  return {
    id: `${product}-${suffix}`, provider: product, authIdentityGeneration: 1,
    login: "opaque-id", displayName: `${product}-${suffix}@example.com`, avatar_url: null,
    authenticated_at: 1, is_default: site === "cn", github_domain: "", buddy: { site },
    subscriptionExpiry: { capability: "automatic", rule: null, ruleNextExpiresAt: null,
      automaticExpiresAt: null, legacyManualExpiresAt: null, manualExpiresAt: null,
      effectiveExpiresAt: null, source: null, kind: null },
  };
}

const products = ["codebuddy_oauth", "workbuddy_oauth"] as const;
const namespace = (product: BuddyProviderType) => product === "workbuddy_oauth" ? "workBuddyOauth" : "codeBuddyOauth";
let container: HTMLDivElement;
let root: Root;
let client: QueryClient;

async function settle() {
  await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
}
async function click(button: HTMLElement) {
  await act(async () => button.click());
  await settle();
}
async function mount(capabilities: AccountManagerCapability[] | null = products.map((product) => capability(product)), canCreate = true) {
  if (capabilities) client.setQueryData(["account-capabilities"], capabilities);
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <OpenAccountService.Provider value={mocks.edit}><AuthCenterPanel serverMode onCreate={canCreate ? mocks.create : undefined} /></OpenAccountService.Provider>
    </QueryClientProvider>,
  ));
  await settle();
}
function trigger(product: BuddyProviderType) {
  return Array.from(container.querySelectorAll<HTMLButtonElement>("button"))
    .find((button) => button.closest("[data-account-product]")?.getAttribute("data-account-product") === product.split("_")[0])!;
}
function panel(product: BuddyProviderType) {
  return trigger(product).closest<HTMLDivElement>("div[data-state]")!;
}
function accountRow(section: HTMLElement, name: string) {
  return Array.from(section.querySelectorAll('[role="region"] span'))
    .find((span) => span.textContent === name)!.parentElement!.parentElement!;
}
function buttonWithin(element: HTMLElement, text: string) {
  const button = Array.from(element.querySelectorAll<HTMLButtonElement>("button"))
    .find((button) => button.textContent === text);
  expect(button, `missing button: ${text}`).toBeTruthy();
  return button!;
}
async function choose(product: BuddyProviderType, site: CodeBuddySite) {
  const select = panel(product).querySelector<HTMLSelectElement>("select")!;
  await act(async () => {
    select.value = site;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
async function fill(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  await act(async () => {
    const prototype = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
    element.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

beforeEach(() => {
  vi.resetAllMocks();
  mocks.accounts = [];
  mocks.loadCapabilities.mockResolvedValue(products.map((product) => capability(product)));
  mocks.listAccounts.mockImplementation(async () => mocks.accounts);
  vi.spyOn(providersApi, "getBundles").mockResolvedValue([]);
  mocks.cancel.mockResolvedValue(undefined);
  mocks.poll.mockResolvedValue(null);
  mocks.saveSettings.mockResolvedValue(true);
  mocks.start.mockImplementation(async (product) => ({
    provider: product, flow: "browser", device_code: `${product}-flow`, user_code: "",
    verification_uri: "https://example.com/oauth", expires_in: 600, interval: 2,
  }));
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  client.setQueryData(["settings"], SERVER_DEFAULT_SETTINGS);
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear(); container.remove(); vi.restoreAllMocks();
});

it("renders the Meta mark for Muse Code and the Muse website mark for Muse Web", async () => {
  await mount([capability("muse_oauth"), capability("muse_web")]);
  expect(container.querySelector('[title="Muse Code"] svg title')?.textContent).toBe("Meta");
  expect(getIconUrl("muse")).toBeTruthy();
  expect(container.querySelector('img[alt="Muse Web"]')?.getAttribute("src")).toBe(getIconUrl("muse"));
});

describe.each(products)("%s in AuthCenter", (product) => {
  it.each(["cn", "intl"] as const)("allows first login at %s without a Provider", async (site) => {
    await mount();
    await click(trigger(product));
    const section = panel(product);
    expect(section.querySelectorAll("select")).toHaveLength(1);
    expect(section.textContent).toContain(i18n.t(`${namespace(product)}.authCenterSiteHint`));
    expect(section.textContent).not.toContain(i18n.t(`${namespace(product)}.siteHint`));
    await choose(product, site);
    await click(buttonWithin(section, i18n.t(`${namespace(product)}.loginWithCodeBuddy`)));
    expect(mocks.start).toHaveBeenCalledWith(product, undefined, undefined, undefined, undefined, site, undefined);
    expect(section.querySelector<HTMLSelectElement>("select")!.disabled).toBe(true);
    expect(section.querySelector<HTMLButtonElement>("details button")!.disabled).toBe(true);
    await click(buttonWithin(section, i18n.t("common.cancel")));
    expect(mocks.cancel).toHaveBeenCalledWith(product, `${product}-flow`);
    expect(section.querySelector<HTMLSelectElement>("select")!.disabled).toBe(false);
    expect(mocks.listAccounts).toHaveBeenCalledTimes(1);
  });

  it.each(["cn", "intl"] as const)("previews and imports at %s, then updates account and quota views", async (site) => {
    await mount(); await click(trigger(product)); await choose(product, site);
    const section = panel(product);
    const payload = { uid: "fixture-uid", accessToken: "fixture-access", refreshToken: "fixture-refresh" };
    await fill(section.querySelector("textarea")!, JSON.stringify(payload));
    mocks.importCredentials.mockResolvedValueOnce({ preview: true, accounts: [{ id: "preview" }] });
    await click(section.querySelector<HTMLButtonElement>("details button")!);
    expect(mocks.importCredentials).toHaveBeenLastCalledWith(product, site, payload, true);
    expect(section.querySelector("details button")?.textContent).toBe(i18n.t(`${namespace(product)}.applyImport`, { count: 1 }));
    const imported = account(product, site);
    const quotaKey = oauthQuotaAccountKey(product, imported.id, imported.authIdentityGeneration);
    client.setQueryData(quotaKey, { remaining: 1 });
    mocks.importCredentials.mockImplementationOnce(async () => {
      mocks.accounts = [imported]; return { preview: false, accounts: [imported] };
    });
    await click(section.querySelector<HTMLButtonElement>("details button")!);
    expect(mocks.importCredentials).toHaveBeenLastCalledWith(product, site, payload, false);
    expect(section.textContent).toContain(imported.displayName);
    expect(section.querySelector("textarea")!.value).toBe("");
    expect(section.querySelectorAll("select")).toHaveLength(1);
    expect(client.getQueryState(quotaKey)?.isInvalidated).toBe(true);
    expect(mocks.saveSettings).not.toHaveBeenCalled();
  });

  it("refreshes the account list after successful OAuth polling", async () => {
    const added = account(product, "cn");
    const quotaKey = oauthQuotaAccountKey(product, added.id, added.authIdentityGeneration);
    client.setQueryData(quotaKey, { remaining: 10 });
    mocks.poll.mockImplementationOnce(async () => { mocks.accounts = [added]; return added; });
    await mount(); await click(trigger(product)); await choose(product, "cn");
    await click(buttonWithin(panel(product), i18n.t(`${namespace(product)}.loginWithCodeBuddy`)));
    await settle();
    expect(mocks.poll).toHaveBeenCalledWith(product, `${product}-flow`, undefined, undefined);
    expect(panel(product).textContent).toContain(added.displayName);
    await click(buttonWithin(panel(product), i18n.t("accounts.create")));
    expect(mocks.create).toHaveBeenCalledWith(`family.${product}`, added.id);
    expect(panel(product).querySelector<HTMLSelectElement>("select")!.disabled).toBe(false);
    expect(panel(product).querySelectorAll("select")).toHaveLength(1);
    expect(client.getQueryState(quotaKey)?.isInvalidated).toBe(true);
  });

  it.each(["cn", "intl"] as const)("repairs the clicked %s account in place without changing the new-login site", async (site) => {
    const preferred = site === "cn" ? "intl" : "cn";
    const target = { ...account(product, site, "target"), authIdentityGeneration: 9, is_default: false };
    const other = { ...account(product, site, "default"), is_default: true, requiresReauthorization: true };
    const healthy = account(product, "intl", "healthy");
    mocks.accounts = [other, { ...target, requiresReauthorization: true }, healthy];
    const quotaKey = oauthQuotaAccountKey(product, target.id, target.authIdentityGeneration);
    client.setQueryData(quotaKey, { remaining: 10 });
    let finish!: (account: ManagedAuthAccount) => void;
    mocks.poll.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await mount(); await click(trigger(product)); await choose(product, preferred);
    const section = panel(product);
    const row = accountRow(section, target.displayName!);
    const otherRow = accountRow(section, other.displayName!);
    const siteName = i18n.t(`${namespace(product)}.${site}Site`);
    const warning = `${i18n.t("buddyAuth.required")} · ${siteName}`;
    const siteSelect = section.querySelector<HTMLSelectElement>("select")!;
    await fill(section.querySelector("textarea")!, "{}");
    await click(buttonWithin(row, warning));
    expect(mocks.start).toHaveBeenCalledExactlyOnceWith(product, undefined, undefined, undefined, undefined, site, target.id, 9);
    expect(mocks.poll).toHaveBeenCalledWith(product, `${product}-flow`, undefined, undefined);
    expect(row.textContent).toContain(i18n.t("buddyAuth.repairHint", { account: target.displayName, site: siteName }));
    expect(row.querySelector("a")?.href).toBe("https://example.com/oauth");
    expect(document.activeElement).toBe(row.querySelector(`a[title="${i18n.t("accountAuth.openManually")}"]`));
    expect(otherRow.querySelector("a")).toBeNull();
    expect(buttonWithin(otherRow, warning).disabled).toBe(true);
    expect(buttonWithin(row, warning).disabled).toBe(true);
    expect(row.querySelector<HTMLButtonElement>(`button[title="${i18n.t("accountAuth.removeAccount")}"]`)!.disabled).toBe(true);
    expect(siteSelect.value).toBe(preferred);
    expect(siteSelect.disabled).toBe(true);
    expect(section.querySelector<HTMLButtonElement>("details button")!.disabled).toBe(true);
    mocks.accounts = [other, target, healthy];
    await act(async () => finish(target)); await settle();
    expect(row.textContent).not.toContain(i18n.t("buddyAuth.required"));
    expect(row.textContent).toContain(siteName);
    expect(row.querySelector("a")).toBeNull();
    expect(buttonWithin(otherRow, warning).disabled).toBe(false);
    expect(siteSelect.disabled).toBe(false);
    expect(siteSelect.value).toBe(preferred);
    expect(section.querySelector("textarea")!.value).toBe("{}");
    expect(client.getQueryState(quotaKey)?.isInvalidated).toBe(true);
    expect(mocks.setDefault).not.toHaveBeenCalled();
    expect(mocks.saveSettings).not.toHaveBeenCalled();
  });

  it("supports cancellation and retry on the same row and keeps ordinary login independent", async () => {
    const target = { ...account(product, "cn"), requiresReauthorization: true };
    mocks.accounts = [target];
    await mount(); await click(trigger(product));
    const section = panel(product);
    const row = accountRow(section, target.displayName!);
    const warning = `${i18n.t("buddyAuth.required")} · ${i18n.t(`${namespace(product)}.cnSite`)}`;
    await click(buttonWithin(row, warning));
    await click(buttonWithin(row, i18n.t("common.cancel")));
    expect(mocks.cancel).toHaveBeenCalledExactlyOnceWith(product, `${product}-flow`);
    expect(row.querySelector("a")).toBeNull();
    mocks.poll.mockRejectedValueOnce(new Error(i18n.t("buddyAuth.mismatch")));
    await click(buttonWithin(row, warning));
    expect(row.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("buddyAuth.mismatch"));
    expect(buttonWithin(row, warning).disabled).toBe(false);
    await click(buttonWithin(section, i18n.t("accountAuth.addAnotherAccount")));
    expect(mocks.start).toHaveBeenLastCalledWith(product, undefined, undefined, undefined, undefined, "intl", undefined);
    expect(row.querySelector("a")).toBeNull();
    expect(row.querySelector('[role="alert"]')).toBeNull();
    expect(buttonWithin(row, warning).disabled).toBe(true);
    await click(buttonWithin(section, i18n.t("common.cancel")));
  });

  it("disables repair during import and cancels the pending flow when the section closes", async () => {
    const target = { ...account(product, "cn"), requiresReauthorization: true };
    mocks.accounts = [target];
    let preview!: (result: object) => void;
    mocks.importCredentials.mockReturnValueOnce(new Promise((resolve) => { preview = resolve; }));
    await mount(); await click(trigger(product));
    const section = panel(product);
    const warning = `${i18n.t("buddyAuth.required")} · ${i18n.t(`${namespace(product)}.cnSite`)}`;
    await fill(section.querySelector("textarea")!, "{}");
    await click(section.querySelector<HTMLButtonElement>("details button")!);
    expect(buttonWithin(section, warning).disabled).toBe(true);
    await act(async () => preview({ preview: true, accounts: [target] })); await settle();
    await click(buttonWithin(section, warning));
    expect(mocks.poll).toHaveBeenCalledTimes(1);
    await click(trigger(product));
    expect(mocks.cancel).toHaveBeenCalledExactlyOnceWith(product, `${product}-flow`);
    await click(trigger(product));
    expect(buttonWithin(panel(product), warning).disabled).toBe(false);
    expect(panel(product).querySelector("a")).toBeNull();
  });

  it("does not guess a site or identity when the account cannot be safely reauthorized", async () => {
    const unknown = { ...account(product, "cn"), buddy: null, requiresReauthorization: true };
    const invalid = { ...account(product, "intl"), authIdentityGeneration: -1, requiresReauthorization: true };
    mocks.accounts = [unknown, invalid];
    await mount(); await click(trigger(product));
    const section = panel(product);
    for (const record of mocks.accounts) {
      const row = accountRow(section, record.displayName!);
      expect(row.textContent).toContain(i18n.t("buddyAuth.required"));
      expect(Array.from(row.querySelectorAll("button")).some((button) =>
        !button.disabled && button.textContent?.includes(i18n.t("buddyAuth.required")))).toBe(false);
    }
    expect(mocks.start).not.toHaveBeenCalled();
  });

  it("shows each account's actual site and isolates default/remove/logout operations", async () => {
    const other = products.find((item) => item !== product)!;
    const cn = account(product, "cn"); const intl = account(product, "intl");
    const unknown = { ...account(product, "intl", "unknown"), buddy: undefined };
    const otherAccount = account(other, "cn");
    mocks.accounts = [cn, intl, unknown, otherAccount];
    mocks.setDefault.mockImplementation(async (provider, id) => {
      mocks.accounts = mocks.accounts.map((item) => item.provider === provider ? { ...item, is_default: item.id === id } : item);
    });
    mocks.remove.mockImplementation(async (provider, id) => {
      mocks.accounts = mocks.accounts.filter((item) => item.provider !== provider || item.id !== id);
    });
    mocks.logout.mockImplementation(async (provider) => {
      mocks.accounts = mocks.accounts.filter((item) => item.provider !== provider);
    });
    await mount(); await click(trigger(product));
    const section = panel(product);
    const row = (name: string) => accountRow(section, name);
    expect(row(cn.displayName!).textContent).toContain(i18n.t(`${namespace(product)}.cnSite`));
    expect(row(intl.displayName!).textContent).toContain(i18n.t(`${namespace(product)}.intlSite`));
    expect(row(unknown.displayName!).textContent).toContain(i18n.t(`${namespace(product)}.unknownSite`));
    expect(section.textContent).not.toContain(otherAccount.displayName);
    await choose(product, "intl");
    expect(row(cn.displayName!).textContent).toContain(i18n.t(`${namespace(product)}.cnSite`));
    await click(buttonWithin(row(intl.displayName!), i18n.t("accountAuth.setAsDefault")));
    expect(mocks.setDefault).toHaveBeenCalledWith(product, intl.id);
    expect(row(intl.displayName!).textContent).toContain(i18n.t("accountAuth.defaultAccount"));
    await click(row(cn.displayName!).querySelector<HTMLButtonElement>(`button[title="${i18n.t("accountAuth.removeAccount")}"]`)!);
    await confirmRemoval();
    expect(mocks.remove).toHaveBeenCalledWith(product, cn.id);
    expect(section.textContent).not.toContain(cn.displayName);
    await click(buttonWithin(section, i18n.t("accountAuth.logoutAll")));
    await confirmRemoval();
    expect(mocks.logout).toHaveBeenCalledWith(product);
    expect(mocks.accounts).toEqual([otherAccount]);
    expect(section.textContent).toContain(i18n.t("accountAuth.notAuthenticated"));
  });

  it("retains an account and reports an in-use deletion failure", async () => {
    const bound = account(product, "cn"); mocks.accounts = [bound];
    mocks.remove.mockRejectedValue(new HttpResponseError("server detail", 409, { code: "tokenswitch_account_in_use" }));
    await mount(); await click(trigger(product));
    const section = panel(product);
    await click(section.querySelector<HTMLButtonElement>(`button[title="${i18n.t("accountAuth.removeAccount")}"]`)!);
    await confirmRemoval();
    expect(section.textContent).toContain(bound.displayName);
    expect(confirmation().textContent).toContain(i18n.t("accounts.inUse"));
    expect(document.body.textContent).not.toContain("server detail");
    expect(mocks.success).not.toHaveBeenCalled();
  });
});

it("keeps page-local site choices separate across products and Accordion remounts", async () => {
  await mount(); await click(trigger("codebuddy_oauth")); await click(trigger("workbuddy_oauth"));
  await choose("workbuddy_oauth", "cn");
  expect(panel("codebuddy_oauth").querySelector<HTMLSelectElement>("select")!.value).toBe("intl");
  await click(trigger("workbuddy_oauth")); await click(trigger("workbuddy_oauth"));
  expect(panel("workbuddy_oauth").querySelector<HTMLSelectElement>("select")!.value).toBe("cn");
  expect(mocks.saveSettings).not.toHaveBeenCalled();
  await act(async () => root.render(<div />));
  await mount(); await click(trigger("workbuddy_oauth"));
  expect(panel("workbuddy_oauth").querySelector<HTMLSelectElement>("select")!.value).toBe("intl");
});

it.each(products)("refreshes %s accounts after an import completes across Accordion remounts without restoring old form state", async (product) => {
  await mount(); await click(trigger(product)); await choose(product, "cn");
  await fill(panel(product).querySelector("textarea")!, "{}");
  mocks.importCredentials.mockResolvedValueOnce({ preview: true, accounts: [{ id: "preview" }] });
  await click(panel(product).querySelector<HTMLButtonElement>("details button")!);
  let finish!: (result: object) => void;
  mocks.importCredentials.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  await click(panel(product).querySelector<HTMLButtonElement>("details button")!);
  await click(trigger(product)); await click(trigger(product));
  await choose(product, "intl");
  const imported = account(product, "cn");
  mocks.accounts = [imported];
  await act(async () => finish({ preview: false, accounts: [imported] })); await settle();
  const section = panel(product);
  expect(section.textContent).toContain(imported.displayName);
  expect(section.querySelector<HTMLSelectElement>("select")!.value).toBe("intl");
  expect(section.querySelector("textarea")!.value).toBe("");
  expect(section.querySelector("details button")!.textContent).toBe(i18n.t(`${namespace(product)}.previewImport`));
});

it.each([
  {}, { inferenceBindingSupported: false }, { credentialOwnership: "metadata_only" },
  { deprecatedForInference: true }, { supportsStartLogin: false, supportsImport: false },
])("hides missing or ineligible Buddy capabilities: %j", async (overrides) => {
  const capabilities = Object.keys(overrides).length
    ? products.map((product) => capability(product, overrides as Partial<AccountManagerCapability>)) : [];
  await mount(capabilities);
  for (const product of products) expect(trigger(product)).toBeUndefined();
  expect(mocks.start).not.toHaveBeenCalled();
});

it.each(products)("shows only %s when it is the sole eligible Buddy capability", async (product) => {
  await mount([capability(product)]);
  expect(trigger(product)).toBeTruthy();
  expect(trigger(products.find((item) => item !== product)!)).toBeUndefined();
});

it("suspends entries while capabilities load and supports retry after failure", async () => {
  let reject!: (reason: Error) => void;
  mocks.loadCapabilities.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }));
  await mount(null);
  expect(container.textContent).toContain(i18n.t("settings.authCenter.capabilityLoading"));
  expect(trigger("workbuddy_oauth")).toBeUndefined();
  await act(async () => reject(new Error("offline"))); await settle();
  expect(container.textContent).toContain(i18n.t("settings.authCenter.capabilityLoadFailed"));
  expect(trigger("codebuddy_oauth")).toBeUndefined();
  await click(buttonWithin(container, i18n.t("common.retry")));
  expect(trigger("codebuddy_oauth")).toBeTruthy(); expect(trigger("workbuddy_oauth")).toBeTruthy();
});

it.each([true, false])("invalidates only live Buddy quota roots when saving settings (WorkBuddy live=%s)", async (workBuddyLive) => {
  const keys = products.map((product) => oauthQuotaAccountKey(product, `${product}-cn`, 1));
  for (const key of keys) client.setQueryData(key, { remaining: 10 });
  const cachedOnly = oauthQuotaAccountKey("cursor_oauth", "cursor-account", 1);
  client.setQueryData(cachedOnly, { remaining: 10 });
  await mount([
    capability("codebuddy_oauth"),
    capability("workbuddy_oauth", {
      supportsLiveQuotaRefresh: workBuddyLive,
      quotaCapability: workBuddyLive ? "live_refresh" : "cached_only",
    }),
  ]);
  await click(Array.from(container.querySelectorAll("button"))
    .find(button => button.textContent?.includes(i18n.t("settings.authCenter.title")))!);
  await fill(container.querySelector<HTMLInputElement>("#oauth-quota-refresh-interval")!, "45");
  await click(buttonWithin(container, i18n.t("common.save")));
  expect(mocks.saveSettings).toHaveBeenCalledWith(expect.objectContaining({ oauthQuotaRefreshIntervalMinutes: 45 }));
  expect(client.getQueryState(keys[0])?.isInvalidated).toBe(true);
  expect(client.getQueryState(keys[1])?.isInvalidated).toBe(workBuddyLive);
  expect(client.getQueryState(cachedOnly)?.isInvalidated).toBe(false);
});

function confirmation() {
  return document.querySelector<HTMLElement>('[role="dialog"]')!;
}
async function confirmRemoval() {
  await click(buttonWithin(confirmation(), i18n.t("accounts.remove")));
}
function fixture(provider: ManagedAuthAccount["provider"], id = String(provider)) {
  return { ...account("codebuddy_oauth", "cn"), provider, id, login: id, displayName: id, email: id,
    subscriptionLevel: "Plus", buddy: provider.endsWith("buddy_oauth") ? { site: "cn" as const } : undefined };
}
function service(name: string, ...accounts: ManagedAuthAccount[]) {
  const apps = ["claude", "codex", "gemini"].slice(0, accounts.length);
  return {
    id: name, name, enabledApps: apps,
    surfaces: Object.fromEntries(accounts.map(({ id, provider, authIdentityGeneration }, i) => [
      apps[i], { providerType: provider, provider: { meta: { authBinding: {
        authProvider: provider, accountId: id, authIdentityGeneration,
      } } } },
    ])),
  } as Awaited<ReturnType<typeof providersApi.getBundles>>[number];
}

const allProducts = [
  "claude_oauth", "github_copilot", "codex_oauth", "grok_oauth", "kiro_oauth", "amazon_q_oauth",
  "muse_oauth", "muse_web", "kimi_code", "devin_oauth", "qoder_cosy", "codebuddy_oauth",
  "workbuddy_oauth", "trae_solo", "trae_raw_chat", "trae_raw_chat_intl",
] as const;

it("shows six collapsed accounts, all service bindings and the remaining login choices", async () => {
  const a = fixture("claude_oauth", "Alice");
  const b = fixture("claude_oauth", "Bob");
  mocks.accounts = [a, b, fixture("claude_oauth", "Carla"), fixture("kimi_code"), fixture("codex_oauth"), fixture("github_copilot")];
  vi.mocked(providersApi.getBundles).mockResolvedValue([service("One", a, b, a), service("Two", b)]);
  await mount(allProducts.map(p => capability(p)));
  const rows = Array.from(container.querySelectorAll("li"));
  expect(rows).toHaveLength(6);
  for (const item of mocks.accounts) {
    const row = rows.find(row => row.textContent?.includes(item.id))!;
    expect(row.textContent).toContain("Plus");
    expect(row.textContent).toContain(i18n.t("accountAuth.defaultAccount"));
    expect(Array.from(row.querySelectorAll("button"), button => button.textContent))
      .toEqual(item === a ? ["One"] : item === b ? ["One", "Two"] : [i18n.t("accounts.create")]);
    if (item !== a && item !== b) expect(row.textContent).toContain(i18n.t("accounts.unused"));
  }
  const headings = container.querySelectorAll("[data-orientation] > h3");
  const add = Array.from(headings).find(h => h.textContent === i18n.t("accounts.add"))!;
  const cards = Array.from(container.querySelectorAll("[data-account-product]"));
  expect(cards.filter(card => add.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING)).toHaveLength(12);
  expect(cards.every(card => card.getAttribute("data-state") === "closed")).toBe(true);
  expect(container.lastElementChild?.lastElementChild?.textContent).toContain(i18n.t("settings.authCenter.title"));
  await click(buttonWithin(container, "One"));
  expect(mocks.edit).toHaveBeenCalledWith(expect.objectContaining({ name: "One" }));
});

it("prioritizes expired accounts and expands an unused account for login", async () => {
  mocks.accounts = [account("codebuddy_oauth", "cn"), { ...account("workbuddy_oauth", "cn"), requiresReauthorization: true }];
  await mount();
  const first = container.querySelector("li")!;
  expect(first.textContent).toContain(mocks.accounts[1].displayName);
  expect(first.textContent).not.toContain(i18n.t("accounts.create"));
  expect(first.querySelector(".text-destructive")?.textContent).toBe(i18n.t("accountRepair.invalid"));
  await click(buttonWithin(container, i18n.t("accountRepair.login")));
  expect(trigger("workbuddy_oauth").getAttribute("aria-expanded")).toBe("true");
  expect(panel("workbuddy_oauth").querySelector("li")?.textContent).not.toContain(i18n.t("accounts.create"));
});

it.each(allProducts)("asks before removing an account from %s", async provider => {
  const item = fixture(provider, "Sample");
  mocks.accounts = [item, fixture(provider, "Another")];
  await mount([capability(provider)]);
  await click(container.querySelector<HTMLButtonElement>("[data-account-product] button")!);
  if (provider === "muse_web") {
    const select = container.querySelector("select")!;
    await act(async () => { select.value = item.id; select.dispatchEvent(new Event("change", { bubbles: true })); });
  }
  const remove = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("accountAuth.removeAccount")}"]`) ??
    buttonWithin(container, i18n.t("accountAuth.removeAccount"));
  await click(remove);
  expect(confirmation().textContent).toContain(item.id);
  expect(confirmation().textContent).toContain(i18n.t("accounts.consequence"));
  expect(mocks.remove).not.toHaveBeenCalled();
  await click(buttonWithin(confirmation(), i18n.t("common.cancel")));
  expect(mocks.remove).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(remove);
  if (provider === "muse_web" || provider === "devin_oauth") return;
  const logout = Array.from(container.querySelectorAll("button")).find(button => button.querySelector(".lucide-log-out"))!;
  await click(logout);
  expect(confirmation().textContent).toContain(i18n.t("accounts.removeAll", { count: 2 }));
  expect(confirmation().textContent).toContain("Another");
  expect(mocks.logout).not.toHaveBeenCalled();
});

it("keeps a failed removal open, prevents repeat clicks and reports success after retry", async () => {
  const item = account("codebuddy_oauth", "cn");
  mocks.accounts = [item];
  let reject!: (error: Error) => void;
  mocks.remove.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }))
    .mockImplementationOnce(async () => { mocks.accounts = []; });
  await mount();
  await click(trigger("codebuddy_oauth"));
  await click(container.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("accountAuth.removeAccount")}"]`)!);
  const remove = buttonWithin(confirmation(), i18n.t("accounts.remove"));
  await act(async () => { remove.click(); remove.click(); });
  expect(remove.disabled).toBe(true);
  expect(mocks.remove).toHaveBeenCalledTimes(1);
  await act(async () => reject(new Error("unavailable")));
  expect(confirmation().textContent).toContain(i18n.t("accounts.failed"));
  expect(mocks.success).not.toHaveBeenCalled();
  await confirmRemoval();
  expect(confirmation()).toBeNull();
  expect(container.textContent).not.toContain(item.displayName);
  expect(mocks.success).toHaveBeenCalledWith(i18n.t("accounts.removed"));
});

it("blocks single and bulk removal when a service uses one account", async () => {
  const bound = account("codebuddy_oauth", "cn");
  mocks.accounts = [bound, account("codebuddy_oauth", "intl")];
  const linked = service("Shared service", bound);
  vi.mocked(providersApi.getBundles).mockResolvedValue([linked]);
  await mount();
  await click(trigger("codebuddy_oauth"));
  for (const button of [buttonWithin(container, i18n.t("accountAuth.logoutAll")),
    container.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("accountAuth.removeAccount")}"]`)!]) {
    await click(button);
    expect(confirmation().textContent).toContain(linked.name);
    expect(Array.from(confirmation().querySelectorAll("button"), b => b.textContent)).not.toContain(i18n.t("accounts.remove"));
    await click(buttonWithin(confirmation(), i18n.t("accounts.open")));
    expect(mocks.edit).toHaveBeenCalledWith(linked);
  }
  expect(mocks.logout).not.toHaveBeenCalled();
  expect(mocks.remove).not.toHaveBeenCalled();
});

it("never describes unavailable service data as unused", async () => {
  mocks.accounts = [account("codebuddy_oauth", "cn")];
  let reject!: (error: Error) => void;
  vi.mocked(providersApi.getBundles).mockImplementation(() => new Promise((_, fail) => { reject = fail; }));
  await mount();
  expect(container.textContent).toContain(i18n.t("accounts.loading"));
  expect(container.textContent).not.toContain(i18n.t("accounts.create"));
  await act(async () => reject(new Error("offline")));
  await settle();
  expect(container.textContent).toContain(i18n.t("accounts.unknown"));
  expect(container.textContent).not.toContain(i18n.t("accounts.unused"));
  expect(container.textContent).not.toContain(i18n.t("accounts.create"));
});

it("keeps a running login mounted when its product moves to signed in", async () => {
  await mount();
  expect(container.textContent).not.toContain(i18n.t("accounts.signedIn"));
  const product = "workbuddy_oauth";
  await click(trigger(product));
  await click(buttonWithin(panel(product), i18n.t("workBuddyOauth.loginWithCodeBuddy")));
  const cancel = buttonWithin(panel(product), i18n.t("common.cancel"));
  await act(async () => { client.setQueryData(["managed-auth-accounts"], [account(product, "cn")]); });
  await settle();
  expect(container.textContent).toContain(i18n.t("accounts.signedIn"));
  expect(trigger(product).getAttribute("aria-expanded")).toBe("true");
  expect(buttonWithin(panel(product), i18n.t("common.cancel"))).toBe(cancel);
  expect(mocks.cancel).not.toHaveBeenCalled();
});

it("provides account overview and removal messages in all four languages", () => {
  for (const locale of ["zh", "zh-TW", "en", "ja"]) {
    for (const key of ["settings.tabAuth", "settings.authCenter.title", ...[
      "create", "createSignedIn", "idle", "usedBy", "usedByMany", "shared", "sharedMany", "another",
      "signedIn", "add", "unused", "loading", "unknown", "loadFailed", "remove", "removeAll",
      "consequence", "inUse", "open", "removed", "failed",
    ].map(k => "accounts." + k)]) {
      expect(i18n.getResource(locale, "translation", key), locale + " " + key).toBeTruthy();
    }
  }
});

it("uses the picker labels and creation targets for all available account families", async () => {
  mocks.accounts = allProducts.map(product => fixture(product));
  await mount(allProducts.map(product => capability(product)));
  for (const family of filterFamilies(providerRegistry.families, "")) {
    const policy = profileById(family.credentialProfileId)!.credentialPolicy;
    if (policy.mode !== "managed_account") continue;
    const item = mocks.accounts.find(a => managedAuthProvidersMatch(a.provider, policy.accountProviderType))!;
    const row = Array.from(container.querySelectorAll("li")).find(li => li.querySelector("span")?.textContent === item.id)!;
    expect(row.closest("[data-account-product]")?.querySelector("button > div > span")?.textContent).toBe(familyLabel(family, i18n.t));
    await click(buttonWithin(row, i18n.t("accounts.create")));
    expect(mocks.create).toHaveBeenLastCalledWith(family.familyId, item.id);
  }
});

it.each([true, false])("keeps service usage visible when expanded (creation allowed=%s)", async allowed => {
  const used = account("codebuddy_oauth", "cn");
  const idle = account("codebuddy_oauth", "intl");
  mocks.accounts = [used, idle];
  vi.mocked(providersApi.getBundles).mockResolvedValue([service("Existing", used)]);
  await mount(undefined, allowed);
  const section = panel("codebuddy_oauth");
  for (const expanded of [false, true]) {
    if (expanded) await click(trigger("codebuddy_oauth"));
    expect(section.textContent).toContain(i18n.t("accounts.unused"));
    buttonWithin(section, "Existing");
    const create = Array.from(section.querySelectorAll("button")).filter(b => b.textContent === i18n.t("accounts.create"));
    expect(create).toHaveLength(allowed ? 1 : 0);
    if (allowed) {
      await click(create[0]);
      expect(mocks.create).toHaveBeenLastCalledWith("family.codebuddy_oauth", idle.id);
    }
  }
});

it.each(allProducts)("annotates the service account selector and hides bulk logout for %s", async provider => {
  const item = fixture(provider, "Member");
  const spare = fixture(provider, "Spare");
  mocks.accounts = [item, spare];
  client.setQueryData(["account-capabilities"], [capability(provider)]);
  client.setQueryData(["managed-auth-status", provider], {
    provider, authenticated: true, accounts: mocks.accounts, default_account_id: item.id,
  });
  const chooseAccount = vi.fn();
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <AccountServices.Provider value={new Map([[item.id, [service("Existing", item)]]])}>
        <ManagedAccountSection providerType={provider} selectedAccountId={item.id} onAccountSelect={chooseAccount} />
      </AccountServices.Provider>
    </QueryClientProvider>,
  ));
  await settle();
  const option = container.querySelector<HTMLOptionElement>('option[value="Member"]')!;
  expect(option?.textContent).toContain(i18n.t("accounts.usedBy", { name: "Existing" }));
  expect(container.querySelector('option[value="Spare"]')?.textContent).not.toContain("Existing");
  expect(container.textContent).toContain(i18n.t("accounts.shared"));
  expect(container.querySelector(".lucide-log-out")).toBeNull();
  const select = option.closest("select")!;
  if (select.querySelector('option[value="none"]')) {
    await act(async () => { select.value = "none"; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(chooseAccount).toHaveBeenCalledWith(item.id);
  }
});
