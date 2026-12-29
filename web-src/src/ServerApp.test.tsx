import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ThemeProvider } from "@/components/theme-provider";
import i18n from "@/i18n";
import * as embeddedAuth from "@/lib/embeddedAuth";
import * as auth from "@/lib/api/auth";
import * as clientBinding from "@/lib/clientBinding";
import { readToken, writeToken } from "@/lib/runtime";
import { setRouterApiToken, readRouterAccessToken } from "@/lib/routerAuth";
import { SERVER_DEFAULT_SETTINGS } from "@/lib/serverDefaultSettings";
import type { WorkspaceRole } from "@/lib/workspaceScope";
import App from "./App";

// Keep the real console and pages mounted. A toolbar-only stub would miss
// role-specific content inserted above or in place of the provider list.
vi.mock("@/components/terminal/TerminalPage", () => ({ default: () => <div data-page="terminal" /> }));

const bundle = {
  id: "example", name: "Example Provider", familyId: "family.custom_http",
  supportedApps: ["codex"], enabledApps: ["codex"], testApp: "codex",
  surfaces: {}, surfaceTestModels: {}, credentialSlots: [],
};
const share = {
  id: "s1", name: "Example Share", bindings: { codex: bundle.id },
  status: "active", subdomain: "example", autoStart: true,
};

let container: HTMLDivElement;
let root: Root;
let client: QueryClient;
let requests: string[];

async function mount(role: WorkspaceRole | "local", bundles: typeof bundle[] = [], shares: typeof share[] | null = []) {
  const tenant = role === "tenant";
  await act(async () => root.render(null));
  client.clear();
  requests = [];
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
    const path = String(input);
    requests.push(path);
    switch (path) {
      case "/web-api/context":
        return Response.json({
          mode: "local-admin", status: "authenticated",
          localOwner: role === "local",
          router: { domain: "router.example.test:8443", url: "https://internal.example.test" },
          workspaceRole: tenant ? "tenant" : null, leaseId: tenant ? "lease-1" : null,
          runtime: { language: "en", enableWebTerminal: true },
        });
      case "/web-api/invoke/get_provider_bundles": return Response.json(bundles);
      case "/web-api/invoke/list_shares":
        return shares === null ? Response.json({ message: "Busy" }, { status: 429 }) : Response.json(shares);
      case "/web-api/invoke/get_settings": return Response.json({ ...SERVER_DEFAULT_SETTINGS, language: "en" });
      case "/web-api/invoke/get_server_store_authority":
        return Response.json({ authority: "committed", counts: { providers: 0, accounts: 0, shares: 0, usageRecords: 0 } });
      case "/web-api/invoke/get_client_tunnel":
        return Response.json({ config: { ownerEmail: "user@example.test", subdomain: "example" } });
      case "/web-api/market/workspace": return Response.json({ role, leaseId: "lease-1" });
      default: return Response.json([]);
    }
  }));
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <ThemeProvider defaultTheme="light"><App /></ThemeProvider>
    </QueryClientProvider>,
  ));
  await settle();
}

async function settle() {
  // React Query batches notifications in the next task.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
}

function toolbarButton(label: string) {
  return Array.from(container.querySelectorAll<HTMLButtonElement>("button[title]")).find(
    button => button.title === label,
  );
}

function dialog() {
  return document.querySelector<HTMLElement>('[role="dialog"]')!;
}

function exitButtons() {
  const labels = [i18n.t("settings.serverSecurity.signOut"), i18n.t("lease.leaveWorkspace")];
  return Array.from(dialog().querySelectorAll("button")).filter(
    button => labels.includes(button.textContent ?? ""),
  );
}

async function closeDialog() {
  const close = dialog().querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("common.close")}"]`)!;
  await act(async () => close.click());
  await settle();
  expect(dialog()).toBeNull();
}

async function navigate(label: string) {
  await act(async () => toolbarButton(label)!.click());
  await settle();
}

function pageContent() {
  const main = container.querySelector("main")!;
  return {
    text: main.textContent,
    buttons: Array.from(main.querySelectorAll("button")).map(button =>
      button.title || button.getAttribute("aria-label") || button.textContent,
    ).filter(label => label !== i18n.t("terminal.nav")),
  };
}

beforeEach(async () => {
  await i18n.changeLanguage("en");
  localStorage.clear();
  window.history.replaceState(null, "", "/?embed=1&view=providers");
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(embeddedAuth, "reportTenantProvider");
  vi.spyOn(clientBinding, "initializeClientBinding").mockResolvedValue(undefined);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
});

afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
  window.history.replaceState(null, "", "/");
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("Client console role parity", () => {
  it.each([
    { state: "populated", bundles: [bundle], shares: [], label: "connection.connect" },
    { state: "sharing", bundles: [bundle], shares: [share], label: "bundleActions.connected" },
  ])("shows the same $state providers page except for Terminal", async ({ bundles, shares, label }) => {
    await mount("owner", bundles, shares);
    expect(toolbarButton(i18n.t("terminal.nav"))).toBeDefined();
    expect(toolbarButton(i18n.t("common.settings"))).toBeDefined();
    expect(toolbarButton(i18n.t("share.title"))).toBeDefined();
    const owner = pageContent();
    expect(owner.text).toContain(i18n.t(label));
    expect(owner.text).toContain(bundle.name);
    expect(embeddedAuth.reportTenantProvider).not.toHaveBeenCalled();
    await mount("tenant", bundles, shares);
    expect(toolbarButton(i18n.t("terminal.nav"))).toBeUndefined();
    expect(pageContent()).toEqual(owner);
    expect(requests).not.toContain("/web-api/auth/methods");
    expect(embeddedAuth.reportTenantProvider).toHaveBeenCalledWith("lease-1");
  });

  it("asks a tenant without accounts to add their own, and leaves the owner page as it was", async () => {
    await mount("owner");
    const owner = pageContent();
    expect(owner.text).toContain(i18n.t("provider.noProviders"));
    expect(owner.text).toContain(i18n.t("providers.addProvider"));
    await mount("tenant");
    const tenant = pageContent();
    expect(tenant.text).toContain(i18n.t("provider.tenantTitle"));
    expect(tenant.text).toContain(i18n.t("provider.moreTypes"));
    expect(tenant.text).not.toContain(i18n.t("provider.noProviders"));
    expect(toolbarButton(i18n.t("terminal.nav"))).toBeUndefined();
    // Everything outside the empty page is still the owner's console.
    const last = owner.buttons.indexOf(i18n.t("providers.addProvider"));
    expect(tenant.buttons.slice(0, last)).toEqual(owner.buttons.slice(0, last));
    expect(embeddedAuth.reportTenantProvider).not.toHaveBeenCalled();
  });

  it("shows the return button only while the provider list is scrolled", async () => {
    await mount("owner", [bundle]);
    const main = container.querySelector("main")!;
    const back = () => toolbarButton(i18n.t("common.backToTop"));
    const scrollTo = vi.fn();
    main.scrollTo = scrollTo;
    expect(back()).toBeUndefined();
    main.scrollTop = 90;
    await act(async () => { main.dispatchEvent(new Event("scroll")); });
    await act(async () => back()!.click());
    expect(scrollTo).toHaveBeenCalledWith({ top: 0, behavior: "smooth" });
    main.scrollTop = 0;
    await act(async () => { main.dispatchEvent(new Event("scroll")); });
    expect(back()).toBeUndefined();
  });

  it("filters by multiple provider families without changing the full counts", async () => {
    await mount("owner", [
      { ...bundle, id: "a", name: "Alpha", familyId: "family.openai_oauth" },
      { ...bundle, id: "b", name: "Beta", familyId: "family.devin_oauth" },
      { ...bundle, id: "c", name: "Gamma", familyId: "family.openai_oauth" },
      { ...bundle, id: "d", name: "Delta" },
    ]);
    expect(container.querySelector('main a img')?.getAttribute("src")).toBe("./favicon.png");
    expect(container.querySelector("main a")?.getAttribute("href")).toBe("https://router.example.test:8443/");
    const row = container.querySelector(`[role="group"][aria-label="${i18n.t("usage.providerType")}"]`)!;
    const [all, first, second, third] = row.querySelectorAll<HTMLButtonElement>("button");
    expect(all.textContent).toBe(i18n.t("common.all"));
    expect(all.getAttribute("aria-pressed")).toBe("true");
    expect(first.title).toContain("(2)");
    const cards = () => Array.from(container.querySelectorAll("main article"));
    await act(async () => first.click());
    expect(cards()).toHaveLength(2);
    expect(cards()[0].textContent).toContain("Alpha");
    expect(cards()[1].textContent).toContain("Gamma");
    await act(async () => second.click());
    expect(cards()).toHaveLength(3);
    expect(third.title).toContain("(1)");
    expect(all.getAttribute("aria-pressed")).toBe("false");
    await act(async () => first.click());
    expect(cards()).toHaveLength(1);
    expect(first.title).toContain("(2)");
    await act(async () => second.click());
    expect(cards()).toHaveLength(4);
    expect(all.getAttribute("aria-pressed")).toBe("true");
    await act(async () => third.click());
    await act(async () => all.click());
    expect(cards()).toHaveLength(4);
  });

  it("keeps destructive actions off the card and offers diagnostics before sync", async () => {
    for (const state of ["pending", "rejected", "synced"]) {
      const record = { ...share, routerSync: { status: state } };
      await mount("owner", [bundle], [record]);
      const labels = pageContent().buttons;
      expect(labels).toContain(i18n.t("bundleActions.more"));
      expect(labels).not.toContain(i18n.t("bundleActions.stop"));
      expect(labels).not.toContain(i18n.t("bundleActions.clone"));
      expect(labels).not.toContain(i18n.t("providerBundle.testModel"));
      if (state === "synced") expect(labels).toContain(i18n.t("connection.connect"));
      else {
        expect(labels).not.toContain(i18n.t("connection.connect"));
        expect(labels).toContain(i18n.t("bundleActions.diagnose"));
      }
      expect(requests.some(path => /stream_check_provider|model_test_provider|share-connection/.test(path))).toBe(false);
    }
  });

  it("does not count a retired provider as a configured workspace", async () => {
    await mount("tenant", [{ ...bundle, familyId: "family.cursor_oauth" }]);
    expect(pageContent().text).toContain(bundle.name);
    expect(embeddedAuth.reportTenantProvider).not.toHaveBeenCalled();
  });

  it("reports the tenant Provider even if the Share list is temporarily unavailable", async () => {
    await mount("tenant", [bundle], null);
    expect(pageContent().text).toContain(bundle.name);
    expect(embeddedAuth.reportTenantProvider).toHaveBeenCalledWith("lease-1");
  });

  it.each(["owner", "tenant"] as const)("opens Share above the existing %s provider list", async role => {
    await mount(role);
    const trigger = toolbarButton(i18n.t("share.title"))!;
    trigger.focus();
    await navigate(i18n.t("share.title"));
    expect(dialog().textContent).toContain(i18n.t("share.empty"));
    expect(pageContent().text).toContain(i18n.t(role === "owner" ? "provider.noProviders" : "provider.tenantTitle"));
    await closeDialog();
    expect(toolbarButton(i18n.t("share.title"))).toBe(trigger);
    expect(document.activeElement).toBe(trigger);
  });

  it("opens authentication directly without Settings tabs and closes with Escape", async () => {
    window.history.replaceState(null, "", "/");
    localStorage.setItem("tokenswitch-client-view", "settings");
    await mount("owner", [bundle]);
    expect(dialog()).toBeNull();
    await navigate(i18n.t("settings.tabAuth"));
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t("settings.tabAuth"));
    expect(dialog().querySelector('[role="tablist"]')).toBeNull();
    expect(pageContent().text).toContain(bundle.name);
    await act(async () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    await settle();
    expect(dialog()).toBeNull();
  });

  it.each(["settings", "shares"])("keeps %s deep links usable without reopening after close", async view => {
    window.history.replaceState(null, "", `/?embed=1&view=${view}#test`);
    await mount("owner");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t(view === "settings" ? "settings.title" : "share.title"));
    await closeDialog();
    expect(window.location.search + window.location.hash).toBe("?embed=1#test");
  });

  it("keeps Settings navigation common while isolating host controls", async () => {
    const tabs = [];
    for (const role of ["owner", "tenant"] as const) {
      await mount(role);
      await navigate(i18n.t("common.settings"));
      const currentTabs = Array.from(dialog().querySelectorAll('[role="tab"]'), tab => tab.textContent);
      expect(currentTabs).toHaveLength(4);
      expect(currentTabs).not.toContain(i18n.t("settings.tabAuth"));
      tabs.push(currentTabs);
      expect(requests.includes("/web-api/invoke/get_server_store_authority")).toBe(role === "owner");
      expect(requests.includes("/web-api/market/workspace")).toBe(role === "tenant");
      if (role === "tenant") {
        expect(dialog().querySelector('input[type="password"]')).toBeNull();
      }
    }
    expect(tabs[1]).toEqual(tabs[0]);
  });

  it.each(["/", "/?embed=1&view=settings"])("leaves Router account logout to the Router at %s", async path => {
    window.history.replaceState(null, "", path);
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
    // A saved API token on the same host must not override this window's SSO.
    setRouterApiToken("previous-login");
    vi.spyOn(embeddedAuth, "embeddedSessionToken").mockReturnValue("current-window");
    vi.spyOn(embeddedAuth, "embeddedAuthHeaders").mockResolvedValue({
      "x-tokenswitch-client-web-session": "current-window",
    });
    await mount("owner");
    if (!dialog()) await navigate(i18n.t("common.settings"));
    expect(dialog().textContent).toContain(i18n.t("settings.serverSecurity.routerSignInDescription"));
    expect(exitButtons()).toHaveLength(0);
    await closeDialog();
    expect(requests).not.toContain("/web-api/auth/router-logout");
    expect(requests).not.toContain("/v1/auth/session/logout");
  });

  it.each(["/", "/?embed=1"])("leaves only the tenant workspace at %s", async path => {
    window.history.replaceState(null, "", path);
    const clear = vi.spyOn(embeddedAuth, "clearEmbeddedSession");
    writeToken("local-owner");
    await mount("tenant");
    await navigate(i18n.t("common.settings"));
    expect(exitButtons().map(button => button.textContent)).toEqual(["Leave workspace"]);
    expect(dialog().textContent).toContain(i18n.t("lease.leaveHint"));
    await act(async () => exitButtons()[0].click());
    expect(clear).toHaveBeenCalledTimes(1);
    expect(container.querySelector("h1")?.textContent).toBe(i18n.t("lease.signIn"));
    expect(client.getQueryCache().getAll()).toHaveLength(0);
    expect(readToken()).toBe("local-owner");
    expect(requests.filter(path => path === "/web-api/context")).toHaveLength(1);
    expect(requests).not.toContain("/v1/auth/session/logout");
  });

  it("can still clear independent local credentials", async () => {
    window.history.replaceState(null, "", "/");
    writeToken("local-owner");
    await mount("local");
    await navigate(i18n.t("common.settings"));
    expect(exitButtons().map(button => button.textContent)).toEqual(["Sign out"]);
    expect(dialog().textContent).not.toContain(i18n.t("settings.serverSecurity.routerSignInTitle"));
    await act(async () => exitButtons()[0].click());
    expect(readToken()).toBeNull();
    expect(container.textContent).toContain(i18n.t("server.auth.openRouterConsole"));
    expect(client.getQueryCache().getAll()).toHaveLength(0);
  });

  it("clears a standalone API token without immediately re-entering Router sign-in", async () => {
    window.history.replaceState(null, "", "/");
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
    setRouterApiToken("fixture");
    await mount("owner");
    await navigate(i18n.t("common.settings"));
    expect(exitButtons().map(button => button.textContent)).toEqual(["Sign out"]);
    await act(async () => exitButtons()[0].click());
    expect(readRouterAccessToken()).toBeNull();
    expect(container.textContent).toContain(i18n.t("server.auth.clientWeb.signedOut"));
    expect(requests.filter(path => path === "/web-api/context")).toHaveLength(1);
    expect(requests).not.toContain("/v1/auth/session/logout");
  });

  it("ignores a background context response that arrives after sign-out", async () => {
    window.history.replaceState(null, "", "/");
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
    setRouterApiToken("fixture");
    await mount("owner");
    await navigate(i18n.t("common.settings"));
    let complete!: (response: Response) => void;
    vi.mocked(fetch).mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    await act(async () => { window.dispatchEvent(new Event("focus")); });
    expect(vi.mocked(fetch).mock.calls.at(-1)?.[0]).toBe("/web-api/context");
    await act(async () => exitButtons()[0].click());
    await act(async () => complete(Response.json({ mode: "local-admin", status: "authenticated" })));
    expect(container.textContent).toContain(i18n.t("server.auth.clientWeb.signedOut"));
    expect(toolbarButton(i18n.t("common.settings"))).toBeUndefined();
    expect(client.getQueryCache().getAll()).toHaveLength(0);
  });

  it.each(["/", "/?embed=1&view=terminal"])("denies stored and requested tenant terminal views at %s", async path => {
    window.history.replaceState(null, "", path);
    localStorage.setItem("tokenswitch-client-view", "terminal");
    await mount("tenant");
    expect(container.querySelector('[data-page="terminal"]')).toBeNull();
    expect(toolbarButton(i18n.t("terminal.nav"))).toBeUndefined();
    expect(toolbarButton(i18n.t("common.settings"))).toBeDefined();
  });
});
