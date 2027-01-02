import * as clipboard from "@/lib/clipboard";
import * as routerAuth from "@/lib/routerAuth";
import { SharePage } from "@/components/share/SharePage";
import { shareKeys } from "@/lib/query/share";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { formatUtcDateTime } from "@/utils/shareUtils";
import type { UsageRequestPage, UsageOverview, UsageMetrics } from "@/types/usage";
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
import { UsageDateRangePicker } from "@/components/usage/UsageDateRangePicker";
import { ServerEvents } from "@/hooks/useServerEvent";
import { shareApi } from "@/lib/api/share";
import { usageKeys } from "@/lib/query/usage";
import { toast } from "sonner";
import * as checks from "@/server/providers/bundles/bundleChecks";
import * as probes from "@/lib/api/model-test";
import * as connection from "@/lib/shareConnection";
import { usageApi } from "@/lib/api/usage";
import type { ProviderBundleUsage, UsageRequest, UsageResponse } from "@/types/usage";
import * as settingsHook from "@/hooks/useSettings";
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

async function mount(role: WorkspaceRole | "local", bundles: typeof bundle[] = [], shares: typeof share[] | null = [], enableWebTerminal = true) {
  const tenant = role === "tenant";
  await act(async () => root.render(null));
  client.clear();
  requests = [];
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL) => {
    const path = String(input);
    requests.push(path);
    if (path.startsWith("/web-api/usage/shares?")) return Response.json({ data: path.includes("recent=true") ? {} : [] });
    if (path.startsWith("/web-api/usage/overview?")) return Response.json({ data: { metrics: {} } });
    switch (path) {
      case "/web-api/context":
        return Response.json({
          mode: "local-admin", status: "authenticated",
          localOwner: role === "local",
          router: { domain: "router.example.test:8443", url: "https://internal.example.test" },
          workspaceRole: tenant ? "tenant" : null, leaseId: tenant ? "lease-1" : null,
          runtime: { language: "en", enableWebTerminal },
        });
      case "/web-api/invoke/get_provider_bundles": return Response.json(bundles);
      case "/web-api/invoke/get_provider_request_defaults":
        return Response.json({ requestTimeoutSeconds: 300, streamFirstByteTimeoutSeconds: 300, streamIdleTimeoutSeconds: 300 });
      case "/web-api/invoke/get_provider_health_check_config":
        return Response.json({ timeoutSeconds: 10, maxRetries: 2, degradedThresholdSeconds: 5,
          testModels: { claude: "a", codex: "b", gemini: "c" } });
      case "/web-api/invoke/get_provider_bundle_share_preflight": return Response.json({ canShare: true });
      case "/web-api/invoke/overwrite_rejected_shares":
        if (requests.filter(path => path.endsWith("/overwrite_rejected_shares")).length === 1) {
          return Response.json({ ok: false, reason: "sync_failed" });
        }
        shares = [share];
        return Response.json({ ok: true });
      case "/web-api/invoke/list_shares":
        return shares === null ? Response.json({ message: "Busy" }, { status: 429 }) : Response.json(shares);
      case "/web-api/invoke/get_log_config": return Response.json({ enabled: true, level: "debug" });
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
  return Array.from(container.querySelectorAll<HTMLButtonElement>("nav button, button[title]")).find(
    button => button.title === label || button.textContent === label,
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

// A jsdom history traversal queues the popstate notification in a second task.
async function closeWithHistory(action: () => void) {
  const change = history.state?.clientDepth
    ? new Promise(resolve => window.addEventListener("popstate", resolve, { once: true })) : undefined;
  await act(async () => { action(); await change; });
  await settle();
}

async function closeDialog() {
  const close = dialog().querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("common.close")}"]`)!;
  await closeWithHistory(() => close.click());
  expect(dialog()).toBeNull();
}

async function navigate(label: string) {
  await act(async () => toolbarButton(label)!.click());
  await settle();
}

function pageContent() {
  const main = container.querySelector("main")!;
  return {
    text: main.textContent?.replace(i18n.t("terminal.nav"), ""),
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
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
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

async function traverse(direction: "back" | "forward", restore = false) {
  await act(async () => {
    const changed = () => new Promise(resolve => window.addEventListener("popstate", resolve, { once: true }));
    window.history[direction]();
    await changed();
    if (restore) await changed();
  });
  await settle();
}

describe("Client navigation", () => {
  const service = { ...bundle, revision: 1, transport: {}, modelPolicyScope: "global" };
  const control = (key: string) => Array.from(document.querySelectorAll("button"))
    .find(b => b.textContent === i18n.t(key))!;
  const param = (key: string) => new URLSearchParams(location.search).get(key);
  const base = "/?routerOrigin=https%3A%2F%2Frouter.example.test#anchor";

  it.each([["auth", "settings.tabAuth"], ["shares", "share.title"], ["usage", "usage.title"],
    ["settings", "settings.title"]])("restores %s on forward and refresh", async (view, label) => {
    history.replaceState(null, "", base);
    await mount("owner");
    const trigger = toolbarButton(i18n.t(label))!;
    trigger.focus();
    await navigate(i18n.t(label));
    expect(param("view")).toBe(view);
    expect(param("routerOrigin")).toBe("https://router.example.test");
    await traverse("back");
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(trigger);
    await traverse("forward");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t(label));
    await mount("owner");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t(label));
    await closeDialog();
    expect(location.search + location.hash).toBe(base.slice(1));
  });

  it("leaves no extra steps after five closes and replaces a direct link", async () => {
    history.replaceState(null, "", "/previous");
    history.pushState(null, "", "/?view=settings&tab=advanced");
    await mount("owner");
    expect(dialog().querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("settings.tabAdvanced"));
    await closeDialog();
    for (let i = 0; i < 5; i++) {
      await navigate(i18n.t("share.title"));
      await closeDialog();
    }
    await traverse("back");
    expect(location.pathname).toBe("/previous");
  });

  const alternate = { ...service, id: "alternate", name: "Other", revision: 7 };
  const listed = { ...share, configRevision: 4, userGrants: { "friend@example.org": { active: true } } };
  const busyAddress = { ...listed, id: "s2", bindings: { codex: alternate.id } };
  const openMore = async () => {
    await act(async () => container.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("bundleActions.more")}"]`)!.click());
    await settle();
  };
  const clickSwitch = async (key: string) => {
    const button = control("switchService." + key);
    expect(button).toBeTruthy();
    await act(async () => button.click());
    await settle();
  };
  const impact = { people: 1, recent: 1, lost: [{ app: "codex", people: 1 }], models: ["old-model"] };
  const mockSwitch = (save: () => Response) => {
    const original = fetch;
    const calls = vi.fn(save);
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).endsWith("/preview_bundle_switch")) return Response.json({ from: impact, to: impact });
      if (String(input).endsWith("/apply_bundle_switch")) return calls();
      return original(input, init);
    }));
    return calls;
  };

  it("switches from the menu, sorts unused addresses first and previews both directions", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service, alternate, { ...service, id: "empty", name: "Unused" }], [listed, busyAddress]);
    const reverse = { from: { id: alternate.id, revision: 7, shareId: "s1", configRevision: 5 },
      to: { id: service.id, revision: 1, shareId: "s2", configRevision: 5 } };
    mockSwitch(() => Response.json({ ok: true, reverse }));
    await openMore();
    await clickSwitch("title");
    expect(param("switchBundle")).toBe(service.id);
    const choices = dialog().querySelectorAll<HTMLButtonElement>("button[aria-pressed]");
    expect(choices[0].textContent).toContain("Unused");
    await act(async () => choices[1].click());
    await settle();
    expect(dialog().textContent).toContain("old-model");
    expect(dialog().textContent).toContain(i18n.t("switchService.lost", { app: "Codex", count: 1 }));
    expect(dialog().textContent).toContain(i18n.t("switchService.both", { name: alternate.name, count: 1, source: service.name }));
    await clickSwitch("swap");
    expect(dialog().textContent).toContain(i18n.t("switchService.done", { name: alternate.name }));
    await clickSwitch("undo");
    const sent = vi.mocked(fetch).mock.calls.filter(([url]) => String(url).endsWith("/preview_bundle_switch"));
    expect(JSON.parse(String(sent.at(-1)?.[1]?.body))).toEqual(reverse);
    expect(control("switchService.swap")).toBeTruthy();
    expect(dialog().querySelector("button[aria-pressed]")).toBeNull();
    await traverse("back");
    expect(dialog()).toBeNull();
  });

  it("switches from deletion without deleting and hides the action for tenants", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service], [listed]);
    await openMore();
    await act(async () => control("confirm.deleteProvider").click());
    expect(dialog().textContent).toContain(i18n.t("switchService.users", { count: 1 }));
    expect(dialog().textContent).toContain(i18n.t("switchService.keepAccess"));
    await clickSwitch("title");
    expect(dialog().textContent).toContain(i18n.t("switchService.empty"));
    expect(requests.some(path => path.includes("delete_provider"))).toBe(false);
    await traverse("back");
    await mount("tenant", [service, alternate], [listed]);
    await openMore();
    expect(control("switchService.title")).toBeFalsy();
  });

  it("retries a busy switch, allows cancellation and keeps a failed confirmation open", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    await mount("owner", [service, alternate], [listed, busyAddress]);
    const save = mockSwitch(() => Response.json({ inFlight: 2 }));
    expect(dialog()).toBeTruthy();
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
    await settle();
    await clickSwitch("swap");
    expect(dialog().textContent).toContain(i18n.t("switchService.busy", { count: 2 }));
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 2100)); });
    expect(save).toHaveBeenCalledTimes(2);
    await clickSwitch("cancelWait");
    save.mockReturnValue(Response.json({}, { status: 409 }));
    await clickSwitch("swap");
    expect(dialog().querySelector('[role="alert"]')).toBeTruthy();
    expect(param("switchBundle")).toBe(service.id);
  });

  it("reviews a one-way switch, disables listed targets and ends busy retries after a minute", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    const rented = { ...service, id: "rented", name: "Listed" };
    const marketSale = { daily: { status: "active", totalDailyUsd: 10, soldDailyUsd: 0 }, token: { status: "unlisted" },
      dailyUrl: "https://example.test/day", tokenUrl: "https://example.test/sale", affectedBuyers: 0 };
    const sale = { ...listed, id: "r", bindings: { codex: rented.id }, marketSale };
    await mount("owner", [service, rented, alternate], [listed, sale]);
    const original = fetch;
    const save = vi.fn(() => Response.json({ inFlight: 1 }));
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).endsWith("/preview_bundle_switch")) return Response.json({
        from: { ...impact, lost: [], models: [], reconfirm: true },
      });
      if (String(input).endsWith("/apply_bundle_switch")) return save();
      return original(input, init);
    }));
    expect(dialog()).toBeTruthy();
    const choices = dialog().querySelectorAll<HTMLButtonElement>("button[aria-pressed]");
    expect(choices[1].disabled).toBe(true);
    expect(choices[1].textContent).toContain(i18n.t("switchService.market"));
    await act(async () => choices[0].click());
    await settle();
    expect(dialog().textContent).toContain(i18n.t("switchService.reconfirm"));
    const label = i18n.t("switchService.apply", { name: alternate.name });
    const confirm = Array.from(dialog().querySelectorAll("button")).find(b => b.textContent === label)!;
    vi.useFakeTimers();
    try {
      await act(async () => confirm.click());
      await act(async () => vi.advanceTimersByTimeAsync(61_000));
      expect(save).toHaveBeenCalledTimes(30);
      expect(dialog().textContent).toContain(i18n.t("switchService.timeout"));
    } finally {
      vi.useRealTimers();
    }
  });

  it("offers a temporary switch on a sign-in warning, but disallows that account as a destination", async () => {
    history.replaceState(null, "", "/");
    const account = { id: "expired", provider: "claude_oauth", login: "Expired", authIdentityGeneration: 3,
      requiresReauthorization: true } as auth.ManagedAuthAccount;
    vi.spyOn(auth, "authListAccounts").mockResolvedValue([account]);
    const authBinding = { accountId: account.id, source: "managed_account", authProvider: account.provider, authIdentityGeneration: 3 };
    const expired = { ...service, familyId: "family.claude_oauth", enabledApps: ["claude"], supportedApps: ["claude"], testApp: "claude",
      surfaces: { claude: { app: "claude", credentialSlots: [], providerType: account.provider,
        provider: { id: service.id, name: service.name, settingsConfig: {}, meta: { authBinding, providerType: account.provider } } } } };
    await mount("owner", [expired, alternate], [listed, busyAddress]);
    await clickSwitch("rescue");
    expect(param("switchBundle")).toBe(service.id);
    await traverse("back");
    history.replaceState(null, "", "/?switchBundle=alternate");
    await mount("owner", [expired, alternate], [listed, busyAddress]);
    const row = dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!;
    expect(row.disabled).toBe(true);
    expect(row.textContent).toContain(i18n.t("switchService.login"));
  });

  it("keeps address prefixes on Sharing and off the home cards", async () => {
    const left = { ...listed, subdomain: "walnut-x" };
    const right = { ...busyAddress, subdomain: "almond-y" };
    await mount("owner", [service, alternate], [left, right]);
    expect(container.querySelector("article")).toBeTruthy();
    expect(container.textContent).not.toContain("walnut-x");
    expect(container.textContent).not.toContain("almond-y");
    await navigate(i18n.t("share.title"));
    expect(dialog().textContent).toContain("walnut-x");
    expect(dialog().textContent).toContain("almond-y");
  });

  it("distinguishes duplicate services and collapses the choices until reselecting", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    const duplicate = { ...alternate, id: "copy" };
    await mount("owner", [service, alternate, duplicate], [listed, { ...busyAddress, subdomain: "walnut-x" },
      { ...busyAddress, id: "s3", bindings: { codex: duplicate.id }, subdomain: "almond-y" }]);
    mockSwitch(() => Response.json({}));
    const rows = () => dialog().querySelectorAll<HTMLButtonElement>("button[aria-pressed]");
    expect(rows()[0].textContent).toContain("Other · walnut-x");
    expect(rows()[1].textContent).toContain("Other · almond-y");
    await act(async () => rows()[1].click());
    await settle();
    expect(rows()).toHaveLength(0);
    expect(dialog().textContent).toContain(i18n.t("switchService.selected", { name: "Other · almond-y" }));
    await clickSwitch("reselect");
    expect(rows()).toHaveLength(2);
    await act(async () => rows()[0].click());
    await closeDialog();
  });

  it("uses account labels for same-name services without addresses", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    const accounts = ["North", "South"].map(login => ({
      id: login.toLowerCase(), provider: "claude_oauth", login, authIdentityGeneration: 1,
    } as auth.ManagedAuthAccount));
    vi.spyOn(auth, "authListAccounts").mockResolvedValue(accounts);
    const services = accounts.map(account => ({
      ...service, id: account.id, name: "Team", familyId: "family.claude_oauth",
      enabledApps: ["claude"], supportedApps: ["claude"], testApp: "claude",
      surfaces: { claude: { app: "claude", credentialSlots: [], providerType: account.provider,
        provider: { id: account.id, name: "Team", settingsConfig: {}, meta: { providerType: account.provider,
          authBinding: { accountId: account.id, authProvider: account.provider, authIdentityGeneration: 1 } } } } },
    }));
    await mount("owner", [service, ...services], [listed]);
    expect(dialog().textContent).toContain("Team · North");
    expect(dialog().textContent).toContain("Team · South");
  });

  it("separates owner use, groups unused interfaces and summarizes an unused peer in one line", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    await mount("owner", [service, alternate], [listed, busyAddress]);
    const original = fetch;
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).endsWith("/preview_bundle_switch")) return Response.json({
        from: { ...impact, ownerUsed: true, lost: [...impact.lost, { app: "claude", people: 0 }, { app: "gemini", people: 0 }] },
        to: { ...impact, people: 0, models: ["hidden-model"] },
      });
      return original(input, init);
    }));
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
    await settle();
    const text = dialog().textContent!;
    const intro = i18n.t("switchService.noChange");
    expect(text).toContain(intro);
    expect(text.indexOf(intro)).toBeLessThan(text.indexOf(i18n.t("switchService.people", { count: 1, recent: 1 })));
    expect(text).toContain(i18n.t("switchService.ownerUsed"));
    const paragraphs = Array.from(dialog().querySelectorAll("p"));
    expect(paragraphs.find(p => p.textContent?.includes("Codex"))?.classList.contains("text-destructive")).toBe(true);
    const unused = paragraphs.find(p => p.textContent?.includes("Claude") && p.textContent.includes("Gemini"));
    expect(unused).toBeTruthy();
    expect(unused!.classList.contains("text-destructive")).toBe(false);
    expect(text).toContain(i18n.t("switchService.unusedAddress", { name: alternate.name }));
    expect(text).not.toContain("hidden-model");
    expect(control("switchService.swap")).toBeFalsy();
  });

  it("offers an explicit override after ten seconds and stops the pending retry", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    await mount("owner", [service, alternate], [listed, busyAddress]);
    const save = mockSwitch(() => Response.json({ inFlight: 2 }));
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
    await settle();
    vi.useFakeTimers();
    try {
      await act(async () => control("switchService.swap").click());
      await act(async () => vi.advanceTimersByTimeAsync(9999));
      expect(control("switchService.force")).toBeFalsy();
      await act(async () => vi.advanceTimersByTimeAsync(1));
      expect(dialog().textContent).toContain(i18n.t("switchService.forceWarning", { count: 2 }));
      save.mockReturnValue(Response.json({ ok: true, reverse: { from: { shareId: "s1" } } }));
      await act(async () => control("switchService.force").click());
      const sent = vi.mocked(fetch).mock.calls.filter(([url]) => String(url).endsWith("/apply_bundle_switch"));
      expect(JSON.parse(String(sent.at(-1)?.[1]?.body)).force).toBe(true);
      expect(JSON.parse(String(sent[0][1]?.body)).force).toBeUndefined();
      await act(async () => vi.advanceTimersByTimeAsync(6000));
      expect(save).toHaveBeenCalledTimes(sent.length);
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes a preview without a discard prompt but blocks Back and Close during submission", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service, alternate], [listed, busyAddress]);
    let finish!: (response: Response) => void;
    const pending = new Promise<Response>(resolve => { finish = resolve; });
    const original = fetch;
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      if (String(input).endsWith("/preview_bundle_switch")) return Response.json({ from: impact, to: impact });
      if (String(input).endsWith("/apply_bundle_switch")) return pending;
      return original(input, init);
    }));
    const choose = async () => {
      await openMore();
      await clickSwitch("title");
      await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
      await settle();
    };
    const closeButton = () => dialog().querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("common.close")}"]`)!;
    await choose();
    await closeWithHistory(() => closeButton().click());
    expect(control("provider.unsavedChanges.discard")).toBeFalsy();
    expect(dialog()).toBeNull();
    await choose();
    await clickSwitch("swap");
    expect(closeButton().disabled).toBe(true);
    await traverse("back", true);
    expect(param("switchBundle")).toBe(service.id);
    await act(async () => finish(Response.json({ ok: true, reverse: { from: { shareId: "s1" } } })));
    await settle();
    await closeDialog();
  });

  it("opens access settings for the address whose reset cycle prevents switching", async () => {
    history.replaceState(null, "", "/?switchBundle=example");
    await mount("owner", [service, alternate], [listed, busyAddress]);
    const original = fetch;
    vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init?: RequestInit) =>
      String(input).endsWith("/preview_bundle_switch")
        ? Response.json({ code: "switch_cycle", details: { side: "to" } }, { status: 409 })
        : original(input, init)));
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-pressed]")!.click());
    await settle();
    expect(dialog().textContent).toContain(i18n.t("switchService.cycle"));
    await act(async () => control("providerBundle.editShare").click());
    await settle();
    expect(param("editBundle")).toBe(alternate.id);
  });

  it("closes the home menu or delete confirmation on Back without deleting", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service]);
    const more = container.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("bundleActions.more")}"]`)!;
    for (const confirm of [false, true]) {
      const push = vi.spyOn(history, "pushState").mockClear();
      await act(async () => more.click());
      expect(push).toHaveBeenCalledOnce();
      if (confirm) await act(async () => control("confirm.deleteProvider").click());
      expect(dialog()).toBeTruthy();
      await traverse("back");
      expect(dialog()).toBeNull();
      expect(requests.some(path => path.includes("delete_provider"))).toBe(false);
    }
  });

  it("keeps the sharing overview under its settings tab", async () => {
    history.replaceState(null, "", "/");
    await mount("owner");
    const request = fetch;
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) =>
      String(input).endsWith("/get_client_tunnel") ? Promise.resolve(Response.json({})) : request(input, init));
    await navigate(i18n.t("share.title"));
    await act(async () => control("share.openShareSettings").click());
    expect(param("tab")).toBe("connection");
    await traverse("back");
    expect(param("view")).toBe("shares");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t("share.title"));
  });

  it.each([true, false])("consumes the Router tenant setup link once (empty=%s)", async empty => {
    history.replaceState(null, "", "/?embed=1&view=providers&add=1");
    await mount("tenant", empty ? [] : [service]);
    await settle();
    expect(location.search).toBe("?embed=1&view=providers");
    expect(!!container.querySelector("#bundle-title")).toBe(empty);
  });

  it("reopens the requested panel after local authentication expires and recovers", async () => {
    history.replaceState(null, "", "/");
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(false);
    await mount("local");
    await navigate(i18n.t("settings.tabAuth"));
    await act(async () => { window.dispatchEvent(new CustomEvent(routerAuth.SERVER_AUTH_EXPIRED_EVENT)); });
    expect(dialog()).toBeNull();
    await act(async () => { window.dispatchEvent(new Event("focus")); });
    await settle();
    expect(dialog()?.querySelector("h2")?.textContent).toBe(i18n.t("settings.tabAuth"));
    await traverse("back");
    expect(dialog()).toBeNull();
  });

  it("keeps Router frame history untouched", async () => {
    const push = vi.spyOn(history, "pushState");
    const back = vi.spyOn(history, "back");
    await mount("tenant", [service]);
    await navigate(i18n.t("settings.tabAuth"));
    await closeDialog();
    await act(async () => control("common.edit").click());
    await act(async () => control("common.cancel").click());
    expect(push).not.toHaveBeenCalled();
    expect(back).not.toHaveBeenCalled();
    expect(location.search).toBe("?embed=1&view=providers");
  });

  const member = (id: string) => ({
    id, provider: "claude_oauth", login: id, authIdentityGeneration: 3, is_default: id === "first",
    subscriptionExpiry: { capability: "automatic", rule: null },
  } as auth.ManagedAuthAccount);

  it.each([0, 1, 2])("offers the right home action for %i usable signed-in accounts", async count => {
    const accounts = [member("first"), member("second")].slice(0, count);
    vi.spyOn(auth, "authListAccounts").mockResolvedValue([...accounts, { ...member("expired"), requiresReauthorization: true }]);
    await mount("owner");
    expect(!!control("accounts.createSignedIn")).toBe(count > 0);
    if (!count) return;
    await act(async () => control("accounts.createSignedIn").click());
    await settle();
    if (count === 1) {
      expect(container.querySelector("#bundle-field-name")).toBeTruthy();
      expect(container.querySelector("#bundle-title")?.parentElement?.textContent).toContain("first");
    } else expect(dialog()?.querySelector("h2")?.textContent).toBe(i18n.t("settings.tabAuth"));
  });

  it.each(["back", "cancel", "embedded cancel", "tenant"])("creates from Accounts and returns there via %s", async action => {
    if (action !== "embedded cancel") history.replaceState(null, "", "/");
    const accounts = [member("first"), member("private-second")];
    vi.spyOn(auth, "authListAccounts").mockResolvedValue(accounts);
    await mount(action === "tenant" ? "tenant" : "owner");
    client.setQueryData(["account-capabilities"], [{
      providerType: "claude_oauth", supportsStartLogin: true, credentialOwnership: "managed_account", inferenceBindingSupported: true,
    }]);
    client.setQueryData(["managed-auth-status", "claude_oauth"], { accounts });
    await navigate(i18n.t("settings.tabAuth"));
    const create = Array.from(dialog().querySelectorAll("button")).filter(b => b.textContent === i18n.t("accounts.create"));
    expect(create).toHaveLength(action === "tenant" ? 0 : 2);
    if (action === "tenant") return;
    await act(async () => create[1].click());
    await settle();
    expect(dialog()).toBeNull();
    expect(container.querySelector("#bundle-field-name")).toBeTruthy();
    expect(container.querySelector("#bundle-title")?.parentElement?.textContent).toContain("Claude OAuth");
    expect(container.querySelector("#bundle-title")?.parentElement?.textContent).toContain("private-second");
    expect(JSON.stringify([location.href, history.state])).not.toContain("private-second");
    if (action === "back") await traverse("back");
    else await closeWithHistory(() => control("common.cancel").click());
    expect(dialog()?.querySelector("h2")?.textContent).toBe(i18n.t("settings.tabAuth"));
  });

  it("keeps the service choice separate from the Codex default and guards usage links", async () => {
    history.replaceState(null, "", "/");
    const accounts = [member("first"), member("second")].map(a => ({ ...a, provider: "codex_oauth" as const }));
    vi.spyOn(auth, "authListAccounts").mockResolvedValue(accounts);
    const linked = {
      ...service, name: "Existing", familyId: "family.openai_oauth",
      surfaces: { codex: { app: "codex", credentialSlots: [], providerType: "codex_oauth",
        provider: { id: service.id, name: "Existing", settingsConfig: {}, meta: { providerType: "codex_oauth",
          authBinding: { accountId: "first", authProvider: "codex_oauth", source: "managed_account", authIdentityGeneration: 3 } } },
      } },
    };
    await mount("owner", [linked]);
    client.setQueryData(["account-capabilities"], [{
      providerType: "codex_oauth", supportsStartLogin: true, credentialOwnership: "managed_account", inferenceBindingSupported: true,
    }]);
    client.setQueryData(["managed-auth-status", "codex_oauth"], { accounts, authenticated: true,
      default_account_id: "first", codex_oauth: { status: "selected", activeAccountId: "first" } });
    await navigate(i18n.t("settings.tabAuth"));
    expect(control("accounts.create")).toBeTruthy();
    await act(async () => control("accounts.create").click());
    await settle();
    expect(container.querySelector("#bundle-title")?.parentElement?.textContent).toContain("second");
    expect(container.textContent).not.toContain(i18n.t("codexOauth.activeAccountBadge", { login: "second" }));
    expect(container.textContent).toContain(i18n.t("accountAuth.selected") + " · second");
    await act(async () => {
      client.setQueryData(["provider-bundles"], [{ ...linked, surfaces: { codex: { ...linked.surfaces.codex,
        provider: { ...linked.surfaces.codex.provider, meta: { authBinding: { accountId: "second", authProvider: "codex_oauth" } } },
      } } }]);
      const name = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(name, "Edited");
      name.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await settle();
    const link = Array.from(container.querySelectorAll("button")).find(b => b.textContent === linked.name)!;
    await act(async () => link.click());
    expect(control("provider.unsavedChanges.discard")).toBeTruthy();
    await act(async () => control("provider.unsavedChanges.discard").click());
    await settle();
    expect(param("editBundle")).toBe(service.id);
  });

  it("opens a fresh add form on forward and handles Escape", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service]);
    const add = control("providers.addProvider");
    add.focus();
    await act(async () => add.click());
    expect(param("add")).toBe("1");
    await traverse("back");
    expect(document.activeElement).toBe(control("providers.addProvider"));
    await traverse("forward");
    expect(container.querySelector("#bundle-title")).toBeTruthy();
    await closeWithHistory(() => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(document.activeElement).toBe(control("providers.addProvider"));
    expect(param("add")).toBeNull();
    expect(container.querySelector("#bundle-title")).toBeNull();
  });

  it("retains only the edit id across reload and guards each Back until discard", async () => {
    history.replaceState(null, "", "/");
    await mount("owner", [service]);
    await act(async () => control("common.edit").click());
    expect(param("editBundle")).toBe(service.id);
    await mount("owner", [service]);
    await settle();
    expect(container.querySelector("#bundle-title")?.textContent).toBe(service.name);
    await act(async () => container.querySelector<HTMLButtonElement>("#bundle-nav-connection")!.click());
    const field = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "Private draft");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    for (const action of ["keepEditing", "discard"]) {
      await traverse("back", true);
      expect(param("editBundle")).toBe(service.id);
      expect(field.value).toBe("Private draft");
      expect(JSON.stringify([location.href, history.state, localStorage, sessionStorage])).not.toMatch(/Private|Example Provider/);
      const choose = () => control("provider.unsavedChanges." + action).click();
      if (action === "discard") await closeWithHistory(choose);
      else await act(async () => choose());
    }
    expect(container.querySelector("#bundle-title")).toBeNull();
    expect(location.search).toBe("");
  });

  it("drops an unknown edit id after loading the list", async () => {
    history.replaceState(null, "", "/?editBundle=gone#keep");
    await mount("owner", [service]);
    await settle();
    expect(location.search + location.hash).toBe("#keep");
    expect(pageContent().text).toContain(service.name);
  });

  it("keeps the disk space notice above long lists on the backup tab", async () => {
    history.replaceState(null, "", "/?view=settings&tab=backup");
    await mount("owner");
    await act(async () => {
      client.setQueryData(["db-backups"], {
        backups: Array.from({ length: 20 }, (_, i) => ({
          filename: "snapshot-" + i, kind: "manual", createdAt: "1700000000000", sizeBytes: 100,
        })),
        status: { automaticSpaceLimit: 2, nextAutomaticAtMs: 1800000000000 },
      });
      await new Promise(resolve => setTimeout(resolve, 0));
    });
    expect(dialog().textContent).toContain(i18n.t("settings.backupManager.lowSpace", { count: 2 }));
    expect(dialog().textContent).toContain("Show all (20)");
  });

  it("uses a localized expiry line for a configured temporary key", async () => {
    history.replaceState(null, "", "/?view=settings&tab=advanced");
    await mount("owner");
    const original = fetch;
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) =>
      String(input).endsWith("/get_api_management")
        ? Promise.resolve(Response.json({ tokenConfigured: true, tokenExpiresAtMs: 1800000000000 }))
        : original(input, init));
    await act(async () => Array.from(dialog().querySelectorAll("button")).find(b =>
      b.textContent?.includes(i18n.t("settings.advanced.apiManagement.title")))!.click());
    await act(async () => { await i18n.changeLanguage("zh"); });
    expect(dialog().textContent).toContain("过期时间：" + new Date(1800000000000).toLocaleString());
  });

  it("explains unavailable log sharing and hides remote examples", async () => {
    history.replaceState(null, "", "/?view=settings&tab=advanced");
    await mount("owner");
    for (const key of ["logConfig", "apiManagement"]) {
      await act(async () => Array.from(dialog().querySelectorAll("button")).find(b =>
        b.textContent?.includes(i18n.t("settings.advanced." + key + ".title")))!.click());
    }
    expect(dialog().textContent).toContain(i18n.t("settings.advanced.logConfig.collectionDisabled"));
    expect(dialog().textContent).toContain(i18n.t("settings.advanced.logConfig.levelDesc.debug"));
    expect(dialog().textContent).not.toContain(i18n.t("settings.advanced.logConfig.levelDesc.trace"));
    expect(dialog().textContent).toContain("No temporary key yet");
    expect(dialog().textContent).not.toContain("Expires at");
    expect(dialog().querySelector("details:not([open]) pre")?.textContent).toContain("/web-api/debug");
  });

  it.each([["share", "tabConnection"], ["connection", "tabConnection"], ["backup", "tabBackup"]])(
    "reads settings tab %s and replaces the URL with current names", async (tab, key) => {
      history.replaceState(null, "", "/?view=settings&tab=" + tab);
      await mount("owner");
      expect(dialog().querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("settings." + key));
      const depth = history.length;
      for (const [label, name] of [["tabGeneral", "general"], ["tabConnection", "connection"], ["tabBackup", "backup"]]) {
        await act(async () => { control("settings." + label).dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
        expect(param("tab")).toBe(name);
        expect(history.length).toBe(depth);
      }
    },
  );

  it.each([["server-storage", "tabAdvanced"], ["service-alerts", "tabGeneral"]])(
    "opens and focuses %s", async (section, tab) => {
      const scroll = vi.fn();
      Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: scroll });
      try {
        history.replaceState(null, "", "/?view=settings&section=" + section);
        await mount("owner");
        await act(async () => { await new Promise(resolve => requestAnimationFrame(resolve)); });
        expect(dialog().querySelector('[aria-selected="true"]')?.textContent).toBe(i18n.t("settings." + tab));
        expect(document.activeElement?.id).toBe(section);
        expect(scroll).toHaveBeenCalledWith({ block: "start" });
        expect(document.getElementById(section)?.querySelector('[aria-expanded="true"]')).toBeTruthy();
      } finally {
        Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
      }
    },
  );

  it.each([
    ["providerDefaults", "server-default-requestTimeoutSeconds", "3601", "301"],
    ["modelTest", "health-max-retries", "", "0"],
    ["modelTest", "health-claude-model", " ", "new-model"],
  ])("keeps the %s draft in %s until saved or discarded", async (panel, id, invalid, valid) => {
    history.replaceState(null, "", "/");
    await mount("owner");
    await navigate(i18n.t("settings.title"));
    const select = (key: string) => act(async () => {
      control("settings." + key).dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    });
    await select("tabAdvanced");
    const toggle = () => act(async () => {
      Array.from(dialog().querySelectorAll("button")).find(b =>
        b.textContent?.includes(i18n.t("settings.advanced." + panel + ".title")))!.click();
    });
    const input = () => document.getElementById(id) as HTMLInputElement;
    const edit = (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(), value);
      input().dispatchEvent(new Event("input", { bubbles: true }));
    });
    const unload = () => !window.dispatchEvent(new Event("beforeunload", { cancelable: true }));
    await toggle();
    const save = () => control("common.save");
    expect(save().disabled).toBe(true);
    await edit(invalid);
    await act(async () => save().click());
    expect(document.activeElement).toBe(input());
    expect(input().getAttribute("aria-invalid")).toBe("true");
    const error = () => input().parentElement?.querySelector('[role="alert"]')?.textContent;
    if (input().max) {
      expect(error()).toContain(input().max);
    } else {
      expect(error()).toBe("Enter a model name.");
      await edit("模".repeat(86));
      expect(error()).toBe("The model name is too long.");
    }
    await edit(valid);
    if (!input().max) expect(input().parentElement?.querySelector("p")).toBeNull();
    expect(unload()).toBe(true);
    await toggle();
    await toggle();
    expect(input().value).toBe(valid);
    await select("tabBackup");
    await act(async () => control("settings.unsavedChanges.keepEditing").click());
    await act(async () => dialog().querySelector<HTMLButtonElement>('button[aria-label="' + i18n.t("common.close") + '"]')!.click());
    await act(async () => control("settings.unsavedChanges.keepEditing").click());
    await traverse("back", true);
    await act(async () => control("settings.unsavedChanges.keepEditing").click());
    expect(input().value).toBe(valid);
    await act(async () => save().click());
    expect(save().disabled).toBe(true);
    expect(unload()).toBe(false);
    await edit(invalid);
    await act(async () => control("settings.advanced.restore").click());
    expect(input().value).toBe(valid);
    expect(unload()).toBe(false);
    await edit(invalid);
    await select("tabBackup");
    await act(async () => control("settings.unsavedChanges.discard").click());
    expect(param("tab")).toBe("backup");
    expect(unload()).toBe(false);
  });

  it.each([false, true])("guards the current settings tab on Back (saving=%s)", async saving => {
    history.replaceState(null, "", "/");
    const original = settingsHook.useSettings;
    vi.spyOn(settingsHook, "useSettings").mockImplementation(() => ({ ...original(), isDirty: true, isSaving: saving }));
    await mount("owner");
    await navigate(i18n.t("settings.title"));
    await act(async () => { control("settings.tabAdvanced").dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
    expect(param("tab")).toBe("advanced");
    await traverse("back", true);
    expect(param("tab")).toBe("advanced");
    expect(dialog()).toBeTruthy();
    if (saving) {
      expect(control("settings.unsavedChanges.discard")).toBeUndefined();
      return;
    }
    await act(async () => control("settings.unsavedChanges.keepEditing").click());
    await traverse("back", true);
    await closeWithHistory(() => control("settings.unsavedChanges.discard").click());
    expect(dialog()).toBeNull();
    expect(location.search).toBe("");
  });
});

describe("Client console role parity", () => {
  it.each([false, true])("orders named toolbar controls for desktop=%s", async desktop => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: desktop && query === "(min-width: 768px)", addEventListener() {}, removeEventListener() {},
    }));
    await mount("owner", [bundle]);
    const nav = container.querySelector("nav[aria-label]");
    expect(nav).toBeTruthy();
    const buttons = Array.from(nav!.querySelectorAll("button"));
    expect(buttons.map(button => button.textContent)).toEqual(["Accounts", "Sharing", "Usage", "Terminal", "Settings"]);
    for (const button of buttons) {
      expect(button.querySelector("svg")).toBeTruthy();
      expect(button.hasAttribute("title") || button.hasAttribute("aria-label")).toBe(false);
    }
    const refresh = container.querySelector('button[aria-label="Refresh"]');
    const add = container.querySelector('button[aria-label="Add service"]');
    expect(add?.textContent).toBe("Add service");
    const controls = Array.from(container.querySelectorAll("main a, main button")).slice(1, 8);
    expect(controls).toEqual(desktop ? [...buttons, refresh, add] : [refresh, add, ...buttons]);
    const terminal = nav!.querySelector<HTMLButtonElement>("[data-terminal-launch]")!;
    expect(terminal.getAttribute("aria-pressed")).toBe("false");
    await act(async () => terminal.click());
    expect(terminal.getAttribute("aria-pressed")).toBe("true");
  });

  it.each(["owner", "tenant"] as const)("opens Usage directly for %s without terminal access", async role => {
    await mount(role, [bundle], [], role === "tenant");
    const buttons = Array.from(container.querySelectorAll("nav button"));
    expect(buttons.map(button => button.textContent)).toEqual(["Accounts", "Sharing", "Usage", "Settings"]);
    await navigate(i18n.t("usage.title"));
    expect(Array.from(dialog().querySelectorAll("h2"), el => el.textContent)).toEqual(["Usage"]);
    const header = dialog().querySelector("header")!;
    expect.soft(header.querySelector("button")?.textContent).toBe(i18n.t("usage.presetToday"));
    expect.soft(header.querySelector('button[aria-pressed="true"]')?.getAttribute("aria-label")).toBe(i18n.t("common.all"));
    expect(dialog().querySelectorAll('[role="tab"]')).toHaveLength(5);
    expect(header.querySelector('button[aria-label="Auto-refresh interval: Every 30 seconds"]')).not.toBeNull();
    expect(requests).not.toContain("/web-api/invoke/get_settings");
  });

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

  it("lets only the owner confirm a single warning for newer Router settings and retry in place", async () => {
    const rejected = { ...share, routerSync: { status: "rejected", code: "router_has_newer_share" } };
    const records = [rejected, { ...rejected, id: "other" }];
    const triggers = () => Array.from(container.querySelectorAll("button"))
      .filter(button => button.textContent === i18n.t("shareRecovery.useLocal"));
    await mount("tenant", [bundle], records);
    expect(triggers()).toHaveLength(0);
    expect(pageContent().text).not.toContain(rejected.routerSync.code);
    await mount("owner", [bundle], records);
    expect(triggers()).toHaveLength(1);
    expect(pageContent().text).toContain(i18n.t("shareRecovery.warning"));
    expect(pageContent().text).not.toContain(rejected.routerSync.code);
    expect(pageContent().buttons).not.toContain(i18n.t("bundleActions.sync"));
    const open = async () => {
      triggers()[0].focus();
      await act(async () => triggers()[0].click());
      expect(dialog().textContent).toContain(i18n.t("shareRecovery.confirm"));
    };
    const choose = async (label: string) => {
      const button = Array.from(dialog().querySelectorAll("button")).find(b => b.textContent === label)!;
      await act(async () => button.click());
      await settle();
    };
    await open();
    await choose(i18n.t("common.cancel"));
    expect(document.activeElement).toBe(triggers()[0]);
    expect(requests).not.toContain("/web-api/invoke/overwrite_rejected_shares");
    await open();
    await choose(i18n.t("shareRecovery.overwrite"));
    expect(pageContent().text).toContain(i18n.t("shareRecovery.failed"));
    expect(document.activeElement).toBe(triggers()[0]);
    await open();
    await choose(i18n.t("shareRecovery.overwrite"));
    expect(triggers()).toHaveLength(0);
    expect(dialog()).toBeNull();
  });

  it("has recovery instructions in every console language", () => {
    for (const lng of ["zh", "zh-TW", "ja", "en"]) {
      for (const key of ["warning", "useLocal", "confirm", "overwrite", "failed", "unsynced"]) {
        expect(i18n.getResource(lng, "translation", `shareRecovery.${key}`)).toBeTruthy();
      }
    }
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

  it.each(["repair", "service", "blocked removal"])("opens the matching editor from Accounts via %s", async action => {
    const user = {
      id: "member", provider: "claude_oauth", login: "Member", authIdentityGeneration: 3,
      requiresReauthorization: true, subscriptionExpiry: { capability: "automatic", rule: null },
    } as auth.ManagedAuthAccount;
    vi.spyOn(auth, "authListAccounts").mockResolvedValue([user]);
    const authBinding = { accountId: user.id, source: "managed_account", authProvider: user.provider, authIdentityGeneration: 3 };
    const linked = {
      ...bundle, name: "Claude OAuth", familyId: "family.claude_oauth", revision: 1, transport: {}, modelPolicyScope: "global",
      enabledApps: ["claude"], supportedApps: ["claude"], testApp: "claude",
      surfaces: { claude: {
        app: "claude", credentialSlots: [], providerType: user.provider, providerTypeId: user.provider,
        provider: { id: bundle.id, name: bundle.name, settingsConfig: {}, meta: { authBinding, providerType: user.provider } },
      } },
    };
    await mount("owner", [linked]);
    client.setQueryData(["account-capabilities"], [{
      providerType: user.provider, supportsStartLogin: true,
      credentialOwnership: "managed_account", inferenceBindingSupported: true,
    }]);
    client.setQueryData(["managed-auth-status", user.provider], { accounts: [user] });
    await navigate(i18n.t("settings.tabAuth"));
    if (action === "blocked removal") {
      await act(async () => dialog().querySelector<HTMLButtonElement>("[data-account-product] button")!.click());
      await act(async () => dialog().querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("accountAuth.removeAccount")}"]`)!.click());
      await settle();
    }
    const text = action === "repair" ? i18n.t("accountRepair.login") : action === "service" ? linked.name : i18n.t("accounts.open");
    const link = Array.from(document.querySelectorAll(action === "service"
      ? '[data-account-product] li button' : '[role="dialog"] button')).find(button => button.textContent === text);
    await act(async () => (link as HTMLButtonElement).click());
    await settle();
    expect(dialog()).toBeNull();
    expect(container.querySelector("#bundle-title")?.textContent).toBe(linked.name);
    if (action === "repair") {
      await act(async () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
      expect(document.activeElement?.id).toBe("bundle-card-repair");
      expect(document.activeElement?.textContent).toContain(user.login);
    }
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
    await closeWithHistory(() => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(dialog()).toBeNull();
  });

  it.each(["settings", "shares", "usage"] as const)("keeps %s deep links usable without reopening after close", async view => {
    window.history.replaceState(null, "", `/?embed=1&view=${view}#test`);
    await mount("owner");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t(view === "shares" ? "share.title" : `${view}.title`));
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
      expect(requests.includes("/web-api/invoke/get_server_store_authority")).toBe(false);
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

  it("refreshes a stopped local sign-in page after resume without a reload", async () => {
    window.history.replaceState(null, "", "/");
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(false);
    let status = "stopped";
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({
      mode: "client-login", status: "auth-required",
      auth: { publicConnection: { url: "https://my-client.router.test", status } },
    })));
    await act(async () => root.render(<QueryClientProvider client={client}><App /></QueryClientProvider>));
    expect(container.textContent).toContain("tokenswitch-client resume");
    status = "connected";
    await act(async () => { window.dispatchEvent(new Event("focus")); });
    expect(container.textContent).not.toContain("tokenswitch-client resume");
    expect(container.textContent).toContain("https://my-client.router.test");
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

describe("Home request history", () => {
  function summary(id: string, requests: number, failures: number, streak = false) {
    return {
      bundleId: id, metrics: { requestCount: requests, failureCount: failures, pendingCount: 0 },
      surfaces: [{ app: "codex", failing: streak ? { count: failures, reason: "auth", lastAtMs: Date.now() } : null }],
    } as ProviderBundleUsage;
  }

  function history(...data: ProviderBundleUsage[]) {
    return vi.spyOn(usageApi, "providerBundles").mockResolvedValue({ data } as UsageResponse<ProviderBundleUsage[]>);
  }

  it("shares one daily query and retains inactive, successful and mixed cards on errors", async () => {
    const api = history(summary("empty", 0, 0), summary("good", 1234, 0), summary("mixed", 9, 2));
    await mount("owner", ["empty", "good", "mixed"].map(id => ({ ...bundle, id })));
    await settle();
    expect(api).toHaveBeenCalledOnce();
    const [{ fromMs, toMs }] = api.mock.calls[0];
    expect(toMs - fromMs).toBe(86_400_000);
    const cards = () => Array.from(container.querySelectorAll("article"), el => el.textContent);
    const before = cards();
    expect(before[0]).not.toContain("24 hours");
    expect(before[1]).toContain("1,234 requests in 24 hours · All succeeded");
    expect(before[2]).toContain("9 requests in 24 hours · 2 failed");
    expect(before[2]).not.toContain("Requests failing");
    api.mockRejectedValue(new Error("Busy"));
    await act(async () => { await client.invalidateQueries({ queryKey: usageKeys.home }); });
    await settle();
    expect(api).toHaveBeenCalledTimes(2);
    expect(cards()).toEqual(before);
  });

  it("keeps the service diagnosis close icon in the header", async () => {
    history(summary(bundle.id, 8, 8, true));
    await mount("owner", [bundle]);
    await settle();
    await navigate(i18n.t("bundleActions.diagnostics"));
    const close = dialog().querySelector(`button[aria-label="${i18n.t("common.close")}"]`);
    expect(close?.querySelector("svg")).toBeTruthy();
    expect(close?.textContent).toBe("");
    await closeDialog();
  });

  it("keeps raw service errors inside closed disclosures, including when checks finish", async () => {
    const message = '{"error":"diagnostic response"}';
    const failure = { status: "failed", success: false, message } as probes.StreamCheckResult;
    vi.spyOn(checks, "supportsConnectivity").mockReturnValue(true);
    vi.spyOn(checks, "supportsModelTest").mockReturnValue(true);
    vi.spyOn(probes, "streamCheckProvider").mockResolvedValue(failure);
    vi.spyOn(probes, "modelTestProvider").mockResolvedValue(failure);
    const errors = vi.spyOn(toast, "error");
    history(summary(bundle.id, 8, 8, true));
    await mount("owner", [{ ...bundle, surfaces: { codex: {
      app: "codex", provider: { id: bundle.id, name: bundle.name, settingsConfig: {} },
    } } }]);
    await settle();
    await navigate(i18n.t("bundleActions.diagnostics"));
    const run = Array.from(dialog().querySelectorAll("button")).filter(b => b.textContent === i18n.t("upstreamChecks.run"));
    for (const button of run) await act(async () => button.click());
    expect(Array.from(dialog().querySelectorAll("details:not([open]) pre"), el => el.textContent)).toEqual([message, message]);
    expect(errors.mock.calls.flat().join(" ")).not.toContain(message);
  });

  it("returns from request details to the same failed test and links to the editor and connection settings", async () => {
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
    window.history.replaceState(null, "", "/");
    history(summary(bundle.id, 8, 8, true));
    vi.spyOn(shareApi, "getConnectInfo").mockResolvedValue({
      shareId: share.id, subdomain: share.subdomain, routerDomain: "example.test",
      tunnelUrl: "https://example.test", note: "", snippets: [{ app: "codex", title: "Codex", env: {} }],
    });
    const row = { requestId: "test-record", app: "codex", startedAtMs: 11, bundleId: bundle.id,
      supportedApps: ["codex"], statusCode: 400, outcome: "upstream_error", shareId: share.id,
      failureClass: "service", serviceFailureReason: "response" } as UsageRequest;
    const meta = { generatedAtMs: 10, toMs: 11, fromMs: 0, total: 0 };
    vi.spyOn(usageApi, "requests").mockResolvedValueOnce({ data: [], meta }).mockResolvedValue({ data: [row], meta });
    const request = vi.spyOn(usageApi, "request").mockResolvedValue({ data: row, meta });
    vi.spyOn(connection, "connectionAction").mockResolvedValueOnce({ success: false, status: 400 })
      .mockRejectedValue(new connection.ConnectionActionError(502));
    const service = { ...bundle, revision: 1, transport: {}, modelPolicyScope: "global" };
    await mount("owner", [service], [share]);
    await settle();
    await navigate(i18n.t("bundleActions.diagnostics"));
    const click = async (key: string) => {
      await act(async () => Array.from(dialog().querySelectorAll("button")).find(b => b.textContent === i18n.t(key))!.click());
      await settle();
    };
    await click("connection.start");
    await click("connection.viewRequest");
    expect(request).toHaveBeenCalledWith(row.requestId);
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(2);
    expect(location.href + JSON.stringify(window.history.state)).not.toContain(row.requestId);
    await traverse("back");
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    expect(dialog().textContent).toContain(i18n.t("usage.serviceFailure.response"));
    await click("usage.openService");
    expect(location.search).toContain("editBundle=" + bundle.id);
    await traverse("back");
    await click("connection.start");
    await click("share.openShareSettings");
    expect(location.search).toContain("tab=connection");
    expect(location.search).toContain("view=settings");
  });

  it("opens diagnostics from the failure badge and filtered history from the summary", async () => {
    vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
    window.history.replaceState(null, "", "/");
    history(summary(bundle.id, 26, 8, true));
    vi.spyOn(shareApi, "getConnectInfo").mockResolvedValue({
      shareId: share.id, subdomain: share.subdomain, routerDomain: "example.test",
      tunnelUrl: "https://example.test", note: "", snippets: [{ app: "codex", title: "Codex", env: {} }],
    });
    await mount("owner", [bundle], [share]);
    await settle();
    const rescue = Array.from(container.querySelectorAll("article button")).find(b => b.textContent === i18n.t("switchService.rescue"));
    expect(rescue).toBeTruthy();
    await act(async () => rescue!.click());
    expect(location.search).toContain("switchBundle=" + bundle.id);
    await traverse("back");
    const badge = toolbarButton(i18n.t("bundleActions.diagnostics"))!;
    expect(badge.textContent).toBe(i18n.t("usage.traffic.badge"));
    await act(async () => badge.click());
    await settle();
    expect(dialog().querySelector("details[open]")?.textContent).toContain(i18n.t("bundleActions.upstream"));
    expect(requests.some(path => path.startsWith("/web-api/usage/requests?"))).toBe(false);
    expect(new URLSearchParams(location.search).get("diagnoseBundle")).toBe(bundle.id);
    await traverse("back");
    expect(dialog()).toBeNull();
    const summaryButton = Array.from(container.querySelectorAll("article button")).find(el => el.textContent?.includes("8 failed"))!;
    await act(async () => summaryButton.click());
    await settle();
    await settle();
    expect(requests.find(path => path.startsWith("/web-api/usage/requests?"))).toContain("outcome=failed");
  });

  it("batches health events across apps and refreshes after the last event", async ({ onTestFinished }) => {
    const subscriptions = vi.spyOn(ServerEvents.prototype, "subscribe");
    const api = history(summary(bundle.id, 8, 8, true));
    await mount("owner", [bundle]);
    await settle();
    const notify = subscriptions.mock.calls.find(([name]) => name === "provider-health.changed")![1];
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    onTestFinished(() => { vi.useRealTimers(); });
    const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    const badge = () => toolbarButton(i18n.t("bundleActions.diagnostics"));
    expect(badge()?.textContent).toBe(i18n.t("usage.traffic.badge"));
    let finishReport!: () => void;
    api.mockImplementationOnce(() => new Promise(resolve => {
      finishReport = () => resolve({ data: [summary(bundle.id, 8, 8, true)] } as UsageResponse<ProviderBundleUsage[]>);
    }));
    notify({ app: "codex" });
    await advance(1_999);
    notify({ app: "claude" });
    notify({ app: "gemini" });
    expect(api).toHaveBeenCalledOnce();
    await advance(1);
    expect(api).toHaveBeenCalledTimes(2);
    api.mockResolvedValue({ data: [summary(bundle.id, 8, 8)] } as UsageResponse<ProviderBundleUsage[]>);
    notify({ app: "codex" });
    // The last event arrived while the previous report was still running.
    await advance(2_000);
    expect(api).toHaveBeenCalledTimes(2);
    finishReport();
    await advance(4_500);
    expect(api).toHaveBeenCalledTimes(3);
    expect(container.textContent).not.toContain(i18n.t("usage.traffic.badge"));
    expect(container.textContent).toContain("8 failed");
  });

  it("sizes all daily labels to their content and bounds custom dates", async () => {
    for (const lang of ["zh", "zh-TW", "en", "ja", "custom"]) {
      const custom = lang === "custom";
      const label = custom ? "2026-01-01 10:00:00 - 2026-01-20 10:00:00" : i18n.t("usage.preset1d", { lng: lang });
      await act(async () => root.render(
        <UsageDateRangePicker selection={{ preset: custom ? "custom" : "1d" }} triggerLabel={label} onApply={() => {}} />,
      ));
      const trigger = container.querySelector("button")!;
      expect(trigger.title).toBe(label);
      expect(trigger.textContent).toBe(label);
      expect(trigger.classList.contains("w-fit")).toBe(true);
      expect(trigger.classList.contains("max-w-full")).toBe(true);
      expect(trigger.classList.contains("shrink-0")).toBe(true);
    }
  });

  it("names the failing app, opens filtered requests and clears them on toolbar reopen", async ({ onTestFinished }) => {
    const scroll = vi.fn(function (this: HTMLElement) { return this.querySelectorAll("tbody tr").length; });
    const previous = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = scroll;
    onTestFinished(() => { HTMLElement.prototype.scrollIntoView = previous; });
    const frame = () => act(async () => { await new Promise(requestAnimationFrame); });
    let release!: () => void;
    const loading = new Promise<void>(resolve => { release = resolve; });
    const fetchPage = vi.spyOn(usageApi, "requests").mockImplementation(async () => {
      await loading;
      const data = Array.from({ length: 8 }, (_, i) => ({
        requestId: String(i), app: "codex", startedAtMs: i, outcome: "client_error", statusCode: 401, usageState: "missing",
      } as UsageRequest));
      return { data, meta: { total: data.length, fromMs: 0, toMs: 10, generatedAtMs: 10 } };
    });
    history(summary(bundle.id, 26, 8, true));
    await mount("owner", [{ ...bundle, enabledApps: ["claude", "codex"], supportedApps: ["claude", "codex"] }]);
    await settle();
    const warning = container.querySelector('article [role="status"]')!;
    expect(warning.textContent).toContain("Codex · Last 8 requests failed");
    expect(warning.textContent).toContain(i18n.t("usage.serviceFailure.auth"));
    expect(container.textContent).toContain(i18n.t("usage.traffic.badge"));
    expect(container.textContent).not.toContain(i18n.t("health.unknown"));
    const trigger = warning.querySelector("button")!;
    trigger.focus();
    await act(async () => trigger.click());
    await settle();
    await settle();
    expect(fetchPage).toHaveBeenCalledOnce();
    const [query] = fetchPage.mock.calls[0];
    expect(query.bundleId).toBe(bundle.id);
    expect(query.outcome).toBe("failed");
    expect(dialog().querySelector("header")?.textContent).toContain("Outcome: " + i18n.t("usage.allFailed"));
    expect(query.toMs - query.fromMs).toBe(86_400_000);
    await frame();
    expect(scroll).not.toHaveBeenCalled();
    await act(async () => { release(); await loading; });
    await settle();
    await frame();
    expect(scroll).toHaveBeenCalledOnce();
    expect(scroll).toHaveBeenCalledWith({ block: "start", behavior: "instant" });
    const target = scroll.mock.contexts[0] as HTMLElement;
    expect(target.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toBe(i18n.t("usage.requestLogs"));
    expect(scroll).toHaveReturnedWith(8);
    await act(async () => { await client.invalidateQueries({ queryKey: ["usage"] }); });
    await frame();
    await act(async () => dialog().querySelector<HTMLButtonElement>('button[title="Codex"]')!.click());
    await settle();
    await frame();
    const switchTab = async (label: string) => {
      const tab = Array.from(dialog().querySelectorAll('[role="tab"]')).find(el => el.textContent === label)!;
      await act(async () => { tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
      await settle();
      await frame();
    };
    await switchTab(i18n.t("usage.modelStats"));
    await switchTab(i18n.t("usage.requestLogs"));
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t("usage.title"));
    expect(scroll).toHaveBeenCalledOnce();
    await closeDialog();
    expect(document.activeElement).toBe(trigger);
    await navigate(i18n.t("usage.title"));
    await frame();
    const [normal] = fetchPage.mock.calls.at(-1)!;
    expect(normal.bundleId).toBeUndefined();
    expect(normal.outcome).toBeUndefined();
    expect(scroll).toHaveBeenCalledOnce();
  });

  it("opens all requests from a successful summary", async () => {
    history(summary(bundle.id, 9, 0));
    await mount("owner", [bundle]);
    await settle();
    const button = Array.from(container.querySelectorAll("article button")).find(el => el.textContent?.includes("All succeeded"))!;
    await act(async () => button.click());
    await settle();
    await settle();
    const path = requests.find(path => path.startsWith("/web-api/usage/requests?"));
    expect(path).toContain("bundleId=example");
    expect(path).not.toContain("outcome=");
    expect(dialog().querySelector("header")?.textContent).toContain(bundle.id);
  });

  it("translates every traffic label and reason in all four locales", async () => {
    for (const lang of ["zh", "zh-TW", "en", "ja"]) {
      const { usage } = await import(`./i18n/server-locales/${lang}.json`);
      expect(usage.allFailed).toBeTruthy();
      for (const key of ["requests", "success", "failures", "pending", "badge", "streak", "view"]) expect(usage.traffic[key]).toBeTruthy();
      for (const key of ["auth", "quota", "rate_limit", "timeout", "network", "upstream", "local"]) expect(usage.serviceFailure[key]).toBeTruthy();
    }
  });
});

describe("Usage failure diagnostics", () => {
  const service = { ...bundle, revision: 1, transport: {}, modelPolicyScope: "global" };
  const metrics = {
    successCount: 2, failureCount: 15, serviceFailureCount: 10, stoppedCount: 1,
    rejectedCount: 2, unknownFailureCount: 2, missingUsageOnSuccessCount: 0,
  } as UsageMetrics;
  const data: UsageOverview = {
    metrics, surfaces: [], omittedServiceFailureCount: 1,
    serviceFailures: Array.from({ length: 6 }, (_, i) => ({
      providerName: i ? "Deleted " + i : "Main", bundleId: i ? "gone-" + i : service.id,
      reason: "network", count: i ? 1 : 4, lastAtMs: 1700000000000,
    })),
  };
  const buttons = (text: string) => Array.from(dialog().querySelectorAll("button")).filter(el => el.textContent === text);
  async function click(text: string) {
    await act(async () => buttons(text)[0].click());
    await settle();
  }
  async function tab(key: string) {
    await act(async () => { buttons(i18n.t(key))[0].dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
    await settle();
  }
  async function open(overview: UsageOverview | null = data, shares: typeof share[] = []) {
    const api = vi.spyOn(usageApi, "overview");
    if (overview) api.mockResolvedValue({ data: overview } as UsageResponse<UsageOverview>);
    else api.mockRejectedValue(new Error("unavailable"));
    const pages = vi.spyOn(usageApi, "requests").mockResolvedValue({
      data: [{ requestId: "a", app: "codex", outcome: "upstream_error", statusCode: 502,
        serviceFailureReason: "network", failureKind: "upstream_connect_error", usageState: "missing",
        startedAtMs: 1700000000000, providerName: "Main", bundleId: service.id } as UsageRequest],
      meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 },
    });
    await mount("owner", [service, { ...service, id: "other", name: "Other" }], shares);
    await navigate(i18n.t("usage.title"));
    await settle();
    return pages;
  }

  it("opens usage details by keyboard, keeps the diagnosis first and returns focus on Escape", async () => {
    const pages = await open();
    const [row] = dialog().querySelectorAll<HTMLTableRowElement>("tbody tr");
    const { data: [request] } = await pages.mock.results[0].value;
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: {
      ...request, supportedApps: ["codex"], recordKind: "user_inference", actualModelSource: "route.model",
    } } as UsageResponse<UsageRequest>);
    expect(row.tabIndex).toBe(0);
    expect(row.getAttribute("aria-label")).toContain(new Date(request.startedAtMs).toLocaleString("en-US"));
    row.focus();
    await act(async () => { row.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.textContent).toContain(i18n.t("usage.serviceFailure.network") + " (502)");
    expect(detail.textContent).toContain(i18n.t("health.advice.network"));
    expect(detail.textContent).toContain(i18n.t("usage.openService"));
    expect(detail.textContent!.indexOf(i18n.t("usage.openService"))).toBeLessThan(detail.textContent!.indexOf("Main"));
    expect(detail.querySelector("details")?.textContent).toContain("upstream_connect_error");
    await act(async () => { document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    await settle();
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    expect(document.activeElement).toBe(row);
  });

  it("shows an unknown duration and keeps the first token after a restart", async () => {
    const pages = await open();
    const request = {
      requestId: "restart", app: "codex", supportedApps: ["codex"], recordKind: "user_inference",
      statusCode: 0, outcome: "interrupted", usageState: "interrupted", failureKind: "server_restarted",
      startedAtMs: 100, completedAtMs: 77484856, endToEndDurationMs: 0, firstTokenMs: 42,
    } as UsageRequest;
    pages.mockResolvedValue({ data: [request], meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: request } as UsageResponse<UsageRequest>);
    await click(i18n.t("usage.viewRecords"));
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    expect(row.textContent).toContain("—");
    expect(row.textContent).not.toContain("0 ms");
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.textContent).toContain("— · " + i18n.t("usage.firstToken") + " 42 ms");
  });

  it("shows only recorded essentials before metering and keeps raw values and a copyable ID in technical details", async () => {
    const pages = await open();
    const request = {
      requestId: "test-123", supportedApps: ["codex"], app: "codex", recordKind: "user_inference",
      actualModelSource: "route.model", familyId: "family.custom_http", shareId: "s1", shareName: "Team",
      requestedModel: "small", actualModel: "large", requestedReasoningEffort: "high", serviceTierDecision: "client_standard",
      outcome: "success", statusCode: 200, usageState: "observed", startedAtMs: 1700000000000, completedAtMs: 1700000000100,
      attemptCount: 1, firstTokenMs: 0, endToEndDurationMs: 100, inputTokens: 1000, outputTokens: 12, cacheReadTokens: 3, cacheCreationTokens: 0,
      userEmail: " ", imageCount: 2, imageWidth: 256, imageHeight: 512,
    } as UsageRequest;
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: request } as UsageResponse<UsageRequest>);
    const copy = vi.spyOn(clipboard, "copyText").mockResolvedValue();
    pages.mockResolvedValue({ data: [request], meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    await click(i18n.t("usage.viewRecords"));
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    const [metering, technical] = detail.querySelectorAll("details");
    expect(metering.querySelector("summary")?.textContent).toBe(i18n.t("share.grantMedia.metering"));
    expect(technical.open).toBe(false);
    expect(technical.querySelector("summary")?.textContent).toBe(i18n.t("share.technicalInfo"));
    const essentials = detail.textContent!.split(metering.textContent!)[0];
    for (const value of [i18n.t("usage.outcomeValue.success"), "small → large", "1,015", "0 ms", "256 × 512"]) {
      expect(essentials).toContain(value);
    }
    expect(essentials).not.toMatch(/user_inference|route.model|family.custom_http|test-123/);
    for (const label of ["attempts", "user", "openService"]) expect(essentials).not.toContain(i18n.t("usage." + label));
    expect(Array.from(detail.querySelectorAll("dd")).every(el => el.textContent?.trim() && el.textContent.trim() !== "-")).toBe(true);
    await act(async () => technical.querySelector("summary")!.click());
    expect(technical.querySelector("dd")?.textContent).toBe("test-123");
    for (const value of ["user_inference", "route.model", "family.custom_http", "high", i18n.t("usage.serviceTierDecision.client_standard")]) {
      expect(technical.textContent).toContain(value);
    }
    await act(async () => technical.querySelector("button")!.click());
    expect(copy).toHaveBeenCalledWith("test-123");
    await act(async () => detail.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("common.close")}"]`)!.click());
    await settle();
    expect(document.activeElement).toBe(row);
  });

  it.each([
    ["auth", "health.advice.key"], ["local", "health.advice.account"], ["quota", "health.advice.quota"],
    ["rate_limit", "health.advice.rate_limit"], ["timeout", "usage.requestAdvice.timeout"], ["upstream", "health.advice.upstream"],
    ["model_not_found", "health.advice.model"], ["empty_incomplete_response", "health.advice.incomplete"],
    ["stopped", "usage.requestAdvice.stopped"], ["rejected", "usage.requestAdvice.rejected"], ["unknown", "usage.requestAdvice.unknown"],
  ])("explains %s even after the service is gone", async (reason, advice) => {
    const pages = await open();
    const { data: [row] } = await pages.mock.results[0].value;
    const kind = reason === "model_not_found" || reason === "empty_incomplete_response";
    const failureClass = ["stopped", "rejected", "unknown"].includes(reason) ? reason : "service";
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: {
      ...row, bundleId: "gone", supportedApps: ["codex"], failureClass, failureKind: kind ? reason : null,
      serviceFailureReason: !kind && failureClass === "service" ? reason : null,
    } } as UsageResponse<UsageRequest>);
    await act(async () => dialog().querySelector<HTMLTableRowElement>("tbody tr")!.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.textContent).toContain(i18n.t(advice));
    expect(detail.textContent).not.toContain(i18n.t("usage.openService"));
  });

  it("explains a context rejection and suggests /compact in the request detail", async () => {
    const pages = await open();
    const { data: [row] } = await pages.mock.results[0].value;
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: {
      ...row, supportedApps: ["codex"], outcome: "client_error", statusCode: 400, failureClass: "rejected",
      failureKind: "context_length_exceeded", serviceFailureReason: null,
    } } as UsageResponse<UsageRequest>);
    await act(async () => dialog().querySelector<HTMLTableRowElement>("tbody tr")!.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.querySelector("h3")?.textContent).toContain(i18n.t("usage.contextLengthExceeded"));
    expect(detail.textContent).toContain(i18n.t("usage.requestAdvice.contextLengthExceeded"));
    expect(detail.textContent).not.toContain(i18n.t("usage.requestAdvice.rejected"));
  });

  it("explains a search the service cannot run in the request detail", async () => {
    const pages = await open();
    const { data: [row] } = await pages.mock.results[0].value;
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: {
      ...row, supportedApps: ["claude"], outcome: "client_error", statusCode: 400, failureClass: "rejected",
      failureKind: "web_search_unsupported", serviceFailureReason: null,
    } } as UsageResponse<UsageRequest>);
    await act(async () => dialog().querySelector<HTMLTableRowElement>("tbody tr")!.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.querySelector("h3")?.textContent).toContain(i18n.t("share.people.noSearch"));
    expect(detail.textContent).toContain(i18n.t("usage.requestAdvice.serverToolUnsupported"));
    expect(detail.textContent).not.toContain(i18n.t("usage.requestAdvice.rejected"));
  });

  it.each([
    ["server_restarted", "unknown", "usage.serverRestarted", "usage.requestAdvice.serverRestarted"],
    ["client_cancelled", "stopped", "usage.failureClass.stopped", "usage.requestAdvice.stopped"],
  ])("explains %s without offering to edit an existing service", async (failureKind, failureClass, label, advice) => {
    const pages = await open();
    const record = {
      requestId: "interrupted", app: "codex", supportedApps: ["codex"], bundleId: service.id,
      startedAtMs: 1700000000000, outcome: "interrupted", failureClass, failureKind, streamStatus: "interrupted",
    } as UsageRequest;
    pages.mockResolvedValue({ data: [record], meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: record } as UsageResponse<UsageRequest>);
    await click(i18n.t("usage.viewRecords"));
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    expect.soft(row.textContent).toContain(i18n.t(label));
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect.soft(detail.querySelector("h3")?.textContent).toContain(i18n.t(label));
    expect.soft(detail.textContent).toContain(i18n.t(advice));
    expect.soft(detail.textContent).not.toContain(i18n.t("usage.requestAdvice.unknown"));
    expect.soft(detail.textContent).not.toContain(i18n.t("usage.openService"));
  });

  it("lists disabled tools per caller but keeps market permissions read-only", async () => {
    const caller = { shareId: share.id, shareName: "Team", userEmail: "alice@example.com", active: true,
      lastAtMs: 1700000000000, count: 2, reason: "capability_disabled" as const, operation: "tool.web_search" as const };
    const buyer = "buyer@example.com";
    const current = { ...share, userGrants: { [buyer]: { email: buyer, role: "shareto", active: true, manager: "routerShareMarket" } } };
    await open({ ...data, serviceFailures: [], blockedCallers: [caller, { ...caller, userEmail: buyer },
      { ...caller, operation: undefined, active: null, userEmail: buyer }] }, [current]);
    expect(dialog().textContent).toContain("Team · Web search is off · alice@example.com · Blocked 2 times");
    expect(dialog().textContent).toContain("Team · Web search is off · buyer@example.com");
    expect(dialog().textContent).toContain("Team · Built-in tools");
    expect(buttons(i18n.t("usage.openTool"))).toHaveLength(1);
  });

  it("shows model blocks, their counts and missing history and links to model settings", async () => {
    const caller = { shareId: share.id, shareName: "Team", userEmail: "alice@example.com", active: false,
      lastAtMs: 1700000000000, count: 9, reason: "model_not_allowed" as const,
      models: [{ model: "gpt-5.4", count: 4 }, { model: "其他", count: 2 }, { model: null, count: 1 }], omittedModelCount: 2 };
    const pages = await open({ ...data, serviceFailures: [], blockedCallers: [caller] }, [share]);
    expect.soft(dialog().textContent).toContain("gpt-5.4 × 4");
    expect.soft(dialog().textContent).toContain("其他 × 2");
    expect.soft(dialog().textContent).toContain("Not recorded × 1");
    expect.soft(dialog().textContent).toContain("2 more models");
    expect.soft(dialog().textContent).toContain(i18n.t("usage.blockResolved"));
    const record = { ...caller, requestId: "filtered", app: "codex", supportedApps: ["codex"],
      outcome: "client_error", statusCode: 403, startedAtMs: caller.lastAtMs, usageState: "missing",
      bundleId: service.id, failureClass: "blocked", shareBlock: { reason: caller.reason } } as UsageRequest;
    pages.mockResolvedValue({ data: [record], meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: record } as UsageResponse<UsageRequest>);
    await click(i18n.t("usage.viewRecords"));
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ failure: caller.reason, userEmail: caller.userEmail });
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    expect.soft(row.textContent).toContain("Not recorded");
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect.soft(detail.querySelector("h3")?.textContent).toContain("Model not allowed");
    expect.soft(detail.textContent).toContain(i18n.t("usage.blockAction.model_not_allowed"));
    await act(async () => Array.from(detail.querySelectorAll("button")).find(b => b.textContent === i18n.t("usage.openService"))!.click());
    await settle();
    expect(container.querySelector("#bundle-panel-models")).toBeTruthy();
  });

  it("shows blocked groups, filters by caller and reason and explains the limit in request details", async () => {
    const caller = { shareId: share.id, shareName: "Team", userEmail: "alice@example.com", active: false, lastAtMs: 1700000000000, count: 4 };
    const pages = await open({ ...data, metrics: { ...metrics, blockedCount: 8 }, serviceFailures: [],
      blockedCallers: [{ ...caller, active: null, reason: "user_parallel_limit", limit: 1 }, { ...caller, reason: "user_expired" }],
      omittedBlockedCallerCount: 2 }, [share]);
    const reason = i18n.t("usage.blockReason.user_parallel_limit");
    expect(dialog().textContent).toContain(`Team · ${reason} · alice@example.com · Blocked 4 times`);
    expect(dialog().textContent?.split(i18n.t("usage.blockResolved"))).toHaveLength(2);
    expect(dialog().textContent).toContain(i18n.t("usage.omittedBlocks", { count: 2 }));
    expect(buttons(i18n.t("usage.openService"))).toHaveLength(2);
    const record = { ...caller, requestId: "blocked", app: "codex", supportedApps: ["codex"],
      outcome: "client_error", statusCode: 409, startedAtMs: caller.lastAtMs, usageState: "missing",
      bundleId: "unresolved-route", failureClass: "blocked", shareBlock: { reason: "user_parallel_limit", limit: 1 } } as UsageRequest;
    pages.mockResolvedValue({ data: [record], meta: { total: 1, fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: record } as UsageResponse<UsageRequest>);
    await click(i18n.t("usage.viewRecords"));
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ shareId: share.id, userEmail: caller.userEmail, failure: "user_parallel_limit" });
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    expect(row.cells[2].textContent).toBe("Team");
    expect.soft(row.textContent).toContain(reason + ": 1 (409)");
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect.soft(detail.querySelector("h3")?.textContent).toBe(reason + ": 1 (409)");
    expect.soft(detail.querySelector("p")?.textContent).toMatch(/limit in the access list\.$/);
  });

  it("collapses long blocked lists, leaves unknown states unmarked and replaces every filter on the next row", async () => {
    const emails = Array.from({ length: 7 }, (_, i) => `u${i}@example.com`);
    vi.spyOn(usageApi, "facets").mockResolvedValue({ data: { bundles: [], models: [], clients: [], usageStates: [],
      shares: ["Team", "Lab"].map((shareName, i) => ({ shareId: i ? "lab" : share.id, shareName, requestCount: 1 })),
      users: emails.map(userEmail => ({ userEmail: userEmail.toUpperCase(), requestCount: 1 })) } } as never);
    const pages = await open({ ...data, serviceFailures: [], omittedServiceFailureCount: 0, blockedCallers: emails.map((userEmail, i) => ({
      shareId: i ? "lab" : share.id, shareName: i ? "Lab" : "Team", userEmail, count: 1, lastAtMs: 1700000000000,
      reason: i ? "user_expired" : "user_exhausted", active: i === 1 ? false : null })) }, [share]);
    const view = i18n.t("usage.viewRecords");
    expect(buttons(view)).toHaveLength(5);
    expect(dialog().textContent?.split(i18n.t("usage.blockResolved"))).toHaveLength(2);
    await click(i18n.t("usage.moreReasons", { count: 2 }));
    expect(buttons(view)).toHaveLength(7);
    for (const [i, shareId, name, failure] of [[0, share.id, "Team", "user_exhausted"], [4, "lab", "Lab", "user_expired"]] as const) {
      await act(async () => buttons(view)[i].click());
      await settle();
      expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ shareId, userEmail: emails[i], failure, bundleId: undefined, outcome: undefined });
      const shown = dialog().querySelector("header")?.textContent;
      expect(shown).toContain("Share: " + name);
      expect(shown).toContain(emails[i].toUpperCase());
      expect(shown).toContain("Outcome: " + i18n.t(`usage.blockReason.${failure}`));
    }
  });

  it("opens 24-hour blocked history from a multi-caller home alert", async () => {
    const base = { shareId: share.id, active: true, count: 4, lastAtMs: 1, reason: "user_expired" as const };
    const overview = vi.spyOn(usageApi, "overview").mockResolvedValue({ data: { ...data, blockedCallers:
      ["a@example.com","b@example.com"].map(userEmail => ({ ...base, userEmail })) } } as UsageResponse<UsageOverview>);
    const pages = vi.spyOn(usageApi, "requests").mockResolvedValue({ data: [], meta: { total: 0 } } as UsageRequestPage);
    await mount("owner", [service], [share]);
    await settle();
    const query = overview.mock.calls[0][0];
    expect(query.toMs - query.fromMs).toBe(86_400_000);
    const alert = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("usage.blockAlert.multiple", { people: 2, count: 8 }));
    alert!.focus();
    await act(async () => alert!.click());
    await settle();
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t("usage.title"));
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ shareId: share.id, failure: "blocked" });
    expect(dialog().querySelector("header")?.textContent).toContain("Outcome: " + i18n.t("usage.failureClass.blocked"));
    await closeDialog();
    expect(document.activeElement).toBe(alert);
  });

  it("expands grouped failures, filters network requests and opens only an existing service", async ({ onTestFinished }) => {
    const previous = HTMLElement.prototype.scrollIntoView;
    const scroll = vi.fn();
    HTMLElement.prototype.scrollIntoView = scroll;
    onTestFinished(() => { HTMLElement.prototype.scrollIntoView = previous; });
    history.replaceState(null, "", "/");
    const pages = await open();
    const view = i18n.t("usage.viewRecords");
    const edit = i18n.t("usage.openService");
    const reason = i18n.t("usage.serviceFailure.network");
    expect(buttons(view)).toHaveLength(3);
    expect(buttons(edit)).toHaveLength(1);
    expect(dialog().textContent).toContain(`Main · ${reason} · 4 failures`);
    expect(dialog().textContent).toContain(new Date(1700000000000).toLocaleString("en-US"));
    expect(dialog().textContent).toContain(i18n.t("usage.omittedFailures", { count: 1 }));
    expect(dialog().textContent).toContain("14.3%");
    expect(dialog().textContent).not.toContain(i18n.t("usage.complete"));
    await click(i18n.t("usage.moreReasons", { count: 3 }));
    expect(buttons(view)).toHaveLength(6);
    await tab("usage.modelStats");
    await click(view);
    await act(async () => { await new Promise(requestAnimationFrame); });
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ bundleId: service.id, failure: "network", outcome: undefined });
    expect(scroll).toHaveBeenCalledWith({ block: "start", behavior: "instant" });
    const row = dialog().querySelector("tbody tr")!.textContent;
    expect(row).toContain(reason);
    expect(row).toContain("502");
    expect(row).not.toContain("upstream_connect_error");
    await click(edit);
    expect(dialog()).toBeNull();
    expect(container.querySelector("#bundle-title")?.textContent).toBe(service.name);
    expect(new URLSearchParams(location.search).get("editBundle")).toBe(service.id);
    await traverse("back");
    expect(dialog().querySelector("h2")?.textContent).toBe(i18n.t("usage.title"));
    expect(dialog().querySelector("tbody tr")?.textContent).toContain(reason);
    expect(dialog().querySelector("header")?.textContent).toContain("Outcome: " + reason);
  });

  it("asks before leaving an unsaved service and keeps the draft on cancel", async () => {
    window.history.replaceState(null, "", "/?view=usage&editBundle=other");
    vi.spyOn(usageApi, "overview").mockResolvedValue({ data } as UsageResponse<UsageOverview>);
    await mount("owner", [service, { ...service, id: "other", name: "Other" }]);
    await settle();
    await act(async () => container.querySelector<HTMLButtonElement>("#bundle-nav-connection")!.click());
    const field = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "Draft");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(i18n.t("usage.openService"));
    const keep = Array.from(document.querySelectorAll("button")).find(el => el.textContent === i18n.t("provider.unsavedChanges.keepEditing"))!;
    await act(async () => keep.click());
    expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Draft");
  });

  it("links each non-service count and keeps stopped and rejected requests out of the rate", async () => {
    const pages = await open({ ...data, serviceFailures: [], omittedServiceFailureCount: 0,
      metrics: { ...metrics, failureCount: 5, serviceFailureCount: 0 } });
    expect(dialog().textContent).toContain("50.0%");
    for (const failure of ["stopped", "rejected", "unknown"] as const) {
      await click(i18n.t(`usage.failureClass.${failure}`) + (failure === "stopped" ? " 1" : " 2"));
      expect(pages.mock.calls.at(-1)?.[0].failure).toBe(failure);
    }
  });

  it("hides empty failure details and links missing usage for successful requests and share users", async () => {
    const complete = { ...metrics, failureCount: 0, serviceFailureCount: 0, unknownFailureCount: 0, missingUsageOnSuccessCount: 1 };
    vi.spyOn(usageApi, "shares").mockResolvedValue({ data: [{
      shareId: "one", metrics: complete, users: [{ userEmail: "user@example.test", metrics: complete }],
    }], meta: { fromMs: 0, toMs: 10, generatedAtMs: 10 } });
    const pages = await open({ metrics: complete, serviceFailures: [], omittedServiceFailureCount: 0, surfaces: [] });
    expect(dialog().textContent).not.toContain(i18n.t("usage.failureReasons"));
    const missing = i18n.t("usage.missingUsage", { count: 1 });
    await click(i18n.t("usage.missingUsageDetail", { count: 1 }));
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ outcome: "success", usageState: "missing_on_success" });
    await tab("usage.shareUsers");
    expect(buttons(missing)).toHaveLength(1);
    await act(async () => buttons(missing)[0].click());
    await settle();
    expect(pages.mock.calls.at(-1)?.[0]).toMatchObject({ shareId: "one", userEmail: "user@example.test", outcome: "success", usageState: "missing_on_success" });
  });

  it("reports a failed overview read instead of empty statistics", async () => {
    await open(null);
    expect(dialog().querySelector('[role="alert"]')?.textContent).toBe(i18n.t("usage.queryFailed"));
    expect(dialog().textContent).not.toContain(i18n.t("usage.failureReasons"));
  });
});

describe("Share overview", () => {
  const service = { ...bundle, revision: 1, transport: {}, modelPolicyScope: "global" };
  const record = {
    ...share,
    bindings: { claude: bundle.id, codex: bundle.id, gemini: bundle.id },
    createdAtMs: Date.UTC(2026, 1, 3),
    requestsCount: 13,
    tokensUsed: 500,
    ownerEmail: "owner@example.test",
  };
  const button = (key: string) => Array.from(document.querySelectorAll("button"))
    .find(item => item.textContent === i18n.t(key))!;
  const page = (startedAtMs?: number, nextCursor?: string): UsageRequestPage => ({
    data: startedAtMs ? [{ startedAtMs, completedAtMs: startedAtMs + 45, requestId: "request", statusCode: 502, endToEndDurationMs: 45 } as UsageRequest] : [],
    meta: { fromMs: 0, toMs: Date.now(), generatedAtMs: Date.now(), total: startedAtMs ? 2 : 0, nextCursor },
  });
  async function open(count = 13) {
    await mount("owner", [service], [{ ...record, requestsCount: count }]);
    await navigate(i18n.t("share.title"));
    await settle();
  }

  it("batches active tunnels, polls only expanded logs and catches up once after being hidden", async () => {
    const rows = ["one", "two", "three"].map(id => normalizeShareRecord({ ...record, id })!);
    const list = vi.spyOn(shareApi, "list").mockResolvedValue(rows);
    const clientTunnel = vi.spyOn(shareApi, "getClientTunnel").mockResolvedValue({} as never);
    const logs = vi.spyOn(usageApi, "requests").mockResolvedValue(page(Date.now()));
    const batches: string[][] = [];
    let summaries = 0;
    vi.stubGlobal("fetch", vi.fn(async (input, init) => {
      if (String(input).endsWith("/get_tunnel_status")) {
        batches.push(JSON.parse(init.body).shareIds);
        return Response.json([]);
      }
      if (String(input).includes("/usage/shares?")) summaries++;
      return Response.json({ data: {} });
    }));
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    const show = async (value: DocumentVisibilityState) => {
      visibility.mockReturnValue(value);
      await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
    };
    vi.useFakeTimers();
    const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    try {
      await act(async () => root.render(<QueryClientProvider client={client}><SharePage /></QueryClientProvider>));
      await advance(5);
      expect.soft(logs).not.toHaveBeenCalled();
      expect.soft(batches).toEqual([["one", "two", "three"]]);
      expect.soft(summaries).toBe(1);
      await act(async () => button("share.requestLogsExpand").click());
      await advance(5);
      expect.soft(logs).toHaveBeenCalledOnce();
      await show("hidden");
      await advance(60000);
      for (const mock of [list, clientTunnel, logs]) expect.soft(mock).toHaveBeenCalledOnce();
      expect.soft(batches).toHaveLength(1);
      expect.soft(summaries).toBe(1);
      await show("visible");
      await advance(10);
      await show("hidden");
      await show("visible");
      await advance(10);
      for (const mock of [list, clientTunnel, logs]) expect.soft(mock).toHaveBeenCalledTimes(2);
      expect.soft(batches).toHaveLength(2);
      expect.soft(summaries).toBe(2);
      await act(async () => button("share.requestLogsCollapse").click());
      await advance(10001);
      expect.soft(logs).toHaveBeenCalledTimes(2);
      await act(async () => button("share.requestLogsExpand").click());
      expect(logs).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  const peopleButton = (count: number) => Array.from(document.querySelectorAll("button"))
    .find(b => b.textContent === i18n.t("share.people.byPerson", { count }))!;
  const person = "person@example.test";
  const assigned = { ...record, userGrants: { [person]: { email: person, revision: 3, role: "shareto" } } };

  it("replaces the share tab, keeps the filter private, restores on Back and warns before public removal", async () => {
    history.replaceState(null, "", "/");
    const other = { ...assigned, id: "public", name: "Public", freeAccess: true };
    await mount("owner", [service], [assigned, other]);
    await navigate(i18n.t("share.title"));
    const depth = history.state.clientDepth;
    await act(async () => Array.from(dialog().querySelectorAll("button"))
      .find(b => b.textContent === i18n.t("providerEdit.grants", { count: 1 }))!.click());
    expect(location.search).toBe("?view=shares&tab=people");
    expect(history.state).toEqual({ clientDepth: depth });
    expect(dialog().querySelector<HTMLInputElement>('input[type="search"]')?.value).toBe(service.name);
    await mount("owner", [service], [assigned, other]);
    expect(peopleButton(1).getAttribute("aria-pressed")).toBe("true");
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-expanded]")!.click());
    const remove = Array.from(dialog().querySelectorAll("button")).filter(b => b.textContent === i18n.t("share.people.remove"));
    await act(async () => remove[1].click());
    expect(document.body.textContent).toContain(i18n.t("share.people.public", { name: "Public" }));
    await traverse("back");
    expect(document.body.textContent).not.toContain(i18n.t("share.people.public", { name: "Public" }));
    expect(peopleButton(1).getAttribute("aria-pressed")).toBe("true");
    await traverse("back");
    expect(dialog()).toBeNull();
  });

  it.for(["ready", "timeout", "close"])("waits for a complete invitation and stops fast polling on %s", async (end, { onTestFinished }) => {
    const extra = ["first", "second", "rejected", "failed", "private"].map(id => ({
      ...record, id, name: "Local", subdomain: id, ownerOnly: id === "private",
    }));
    const list = vi.spyOn(shareApi, "list").mockResolvedValue([assigned, ...extra].map(row => normalizeShareRecord(row)!));
    const healthy = { info: { healthy: true } } as Awaited<ReturnType<typeof shareApi.getTunnelStatus>>;
    vi.spyOn(shareApi, "getClientTunnelStatus").mockResolvedValue(healthy);
    vi.spyOn(shareApi, "getTunnelStatus").mockResolvedValue(healthy);
    const connect = vi.spyOn(shareApi, "getConnectInfo").mockImplementation(async id => ({
      shareId: id, subdomain: id, routerDomain: "router.example.test", snippets: [{}],
    } as Awaited<ReturnType<typeof shareApi.getConnectInfo>>));
    await mount("owner");
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(1).click());
    await act(async () => button("share.people.add").click());
    const options = document.querySelectorAll<HTMLButtonElement>('[role="checkbox"]:not(:disabled)');
    await act(async () => options.forEach(option => option.click()));
    const snapshots = (ready: string[]) => [normalizeShareRecord(assigned)!, ...extra.map(row => normalizeShareRecord({
      ...row, userGrants: assigned.userGrants, routerSync: row.id === "failed" ? { status: "pending", message: "internal-error" }
        : { status: row.id === "rejected" ? "rejected" : ready.includes(row.id) ? "synced" : "pending" },
    })!)];
    const pending = snapshots([]);
    vi.spyOn(shareApi, "updateUsers").mockImplementation(async ({ shareId }) => pending.find(s => s.id === shareId)!);
    list.mockResolvedValue(pending);
    vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
    onTestFinished(() => { vi.useRealTimers(); });
    const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    await act(async () => button("common.save").click());
    await advance(5);
    const waiting = () => Array.from(document.querySelectorAll('[role="status"]')).filter(el =>
      el.textContent === i18n.t("share.people.syncing"));
    expect.soft(waiting()).toHaveLength(1);
    expect.soft(document.body.textContent).not.toContain(i18n.t("share.invite.unsynced"));
    list.mockClear();
    await advance(1900);
    expect(list).not.toHaveBeenCalled();
    list.mockResolvedValue(snapshots(["first"]));
    await advance(100);
    expect.soft(list).toHaveBeenCalledOnce();
    expect.soft(connect).not.toHaveBeenCalled();
    expect.soft(document.body.textContent).not.toContain("focusId=first");
    if (end === "close") {
      await act(async () => button("common.done").click());
    } else if (end === "ready") {
      list.mockResolvedValue(snapshots(["first", "second"]));
      await advance(2000);
      expect(document.body.textContent).toContain("focusId=first");
      expect(document.body.textContent).toContain("focusId=second");
      expect(document.body.textContent).toContain("Local · private · " + i18n.t("share.invite.ownerOnly"));
      expect(document.body.textContent).toContain("Local · rejected · " + i18n.t("share.invite.unsynced"));
      expect(document.body.textContent).not.toContain("internal-error");
    } else {
      await advance(57900);
      expect(waiting()).toHaveLength(1);
      await advance(100);
      expect(document.body.textContent).toContain(i18n.t("share.invite.unsynced"));
    }
    expect(waiting()).toHaveLength(0);
    list.mockClear();
    await advance(2100);
    expect(list).not.toHaveBeenCalled();
  });

  it("distinguishes repeated names throughout the person dialog and leaves off redundant labels", async () => {
    const second = { ...assigned, id: "second", subdomain: "other" };
    await mount("owner", [], [assigned, second]);
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(1).click());
    const firstLabel = assigned.name + " · " + assigned.subdomain;
    const secondLabel = second.name + " · " + second.subdomain;
    expect.soft(dialog().textContent).toContain(firstLabel);
    expect.soft(dialog().textContent).toContain(secondLabel);
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-expanded]")!.click());
    expect.soft(dialog().textContent).not.toContain(" · Granted");
    await act(async () => button("share.people.add").click());
    const label = document.querySelector('label[for="person-service-0"]')!;
    expect.soft(label.textContent).toContain(firstLabel);
    expect.soft(label.textContent).toContain(i18n.t("share.people.already"));
    expect.soft(label.textContent).not.toContain("· " + i18n.t("share.people.already"));
    await act(async () => button("common.close").click());
    await act(async () => button("share.people.remove").click());
    const confirm = button("share.people.confirm");
    expect.soft(confirm.closest('[role="dialog"]')!.textContent).toContain(firstLabel);
    vi.spyOn(shareApi, "updateUsers").mockResolvedValue(normalizeShareRecord(record)!);
    await act(async () => confirm.click());
    expect.soft(button("common.done").closest('[role="dialog"]')!.textContent).toContain(firstLabel);
  });

  it.each(["saved", "cancelled", "failed"])("reports web search assignment per service (%s)", async result => {
    const eligible = { ...record, grantCapabilityPolicy: true, configRevision: 2 };
    const other = { ...service, name: "Second", id: "other" };
    const unsupported = { ...eligible, id: "second", name: "Second", bindings: { codex: other.id } };
    const rows = [eligible, unsupported].map(row => normalizeShareRecord(row)!);
    vi.spyOn(shareApi, "list").mockResolvedValue(rows);
    await mount("owner", [service, other], [eligible, unsupported]);
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(0).click());
    await act(async () => button("share.people.assign").click());
    const field = document.querySelector<HTMLInputElement>("#person-email")!;
    const preview = vi.spyOn(shareApi, "previewGrantCapabilities").mockImplementation(async (shareId, input) => ({
      displayVersion: 3, shareId, configRevision: 2, ready: true, unavailable: false,
      rows: shareId === eligible.id ? [{ operation: "tool.web_search", available: true, selected: false, needsReconfirm: false }] : [],
      ...(!input.subject && { expiresAt: Date.now() + 50000, previewCredential: "review",
        requiredAcknowledgements: [{ scope: person, condition: "gap", operation: "tool.web_search" as const }] }),
    }));
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, person);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const options = document.querySelectorAll<HTMLButtonElement>('[role="checkbox"]');
    await act(async () => { options[0].click(); options[1].click(); });
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 250)); });
    const allow = document.querySelector<HTMLButtonElement>("#person-search");
    expect(allow?.getAttribute("aria-checked")).toBe("false");
    expect(preview).toHaveBeenCalledTimes(2);
    await act(async () => {
      allow!.click();
      document.querySelectorAll<HTMLButtonElement>("#person-limit-presets button")[1].click();
    });
    const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(result !== "cancelled").mockReturnValue(true);
    vi.spyOn(shareApi, "preflightProviderBundleShare").mockResolvedValue({ canShare: true } as never);
    const review = vi.spyOn(shareApi, "saveProviderBundleShare").mockResolvedValue(normalizeShareRecord({
      ...eligible, routerSync: { status: "synced" },
      userGrants: { [person]: { ...assigned.userGrants[person], policy: { allowedOperations: ["tool.web_search"] } } },
    })!);
    if (result === "failed") review.mockRejectedValueOnce(new Error("offline"));
    const basic = vi.spyOn(shareApi, "updateUsers").mockResolvedValue(rows[1]);
    await act(async () => button("common.save").click());
    expect(confirm).toHaveBeenCalledWith(expect.stringContaining(i18n.t("share.grantMedia.confirmTokenGap")));
    expect(review.mock.calls.map(([p]) => p.shareId)).toEqual(result === "cancelled" ? [] : [eligible.id]);
    expect(basic.mock.calls.map(([p]) => p.shareId)).toEqual(["second"]);
    const messages = () => Array.from(document.querySelectorAll("p"), p => p.textContent);
    const expected = result === "cancelled" ? "You cancelled the confirmation. Nothing was saved." : i18n.t("share.people." + result);
    expect(messages()).toContain(service.name + " · " + expected);
    expect(messages()).toContain("Second · Saved · Web search isn’t supported");
    if (result !== "saved") {
      await act(async () => button("share.people.retry").click());
      expect(confirm).toHaveBeenCalledTimes(2);
      expect(basic).toHaveBeenCalledOnce();
      expect(messages()).toContain(service.name + " · Saved");
    }
  });

  it.each([true,false])("saves sequentially without duplicate clicks and retries only failed services (partial=%s)", async partial => {
    const rows = [record, { ...record, id: "second", name: "Second" }];
    const list = vi.spyOn(shareApi, "list").mockResolvedValue(rows.map(row => normalizeShareRecord(row)!));
    await mount("owner", [], rows);
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(0).click());
    await act(async () => button("share.people.assign").click());
    const field = document.querySelector<HTMLInputElement>('input[type="email"]')!;
    expect(document.body.textContent).toContain(i18n.t("share.people.separate"));
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, person);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const options = document.querySelectorAll<HTMLButtonElement>('[role="checkbox"]');
    await act(async () => { options[0].click(); options[1].click(); });
    let release!: () => void;
    const wait = new Promise<void>(resolve => { release = resolve; });
    const saved = rows.map(row => normalizeShareRecord({ ...row, userGrants: assigned.userGrants })!);
    const write = vi.spyOn(shareApi, "updateUsers").mockImplementationOnce(async () => { await wait; return saved[0]; });
    if (partial) write.mockRejectedValueOnce(Error("private-diagnostic"));
    write.mockResolvedValue(saved[1]);
    const save = button("common.save");
    await act(async () => { save.click(); save.click(); });
    expect(write).toHaveBeenCalledOnce();
    list.mockResolvedValue(saved);
    await act(async () => release());
    await settle();
    expect(write).toHaveBeenCalledTimes(2);
    expect(document.body.textContent).not.toContain("private-diagnostic");
    expect.soft(document.body.textContent).not.toContain(i18n.t("share.people.separate"));
    if (partial) {
      await closeWithHistory(() => button("common.done").click());
      const entry = Array.from(dialog().querySelectorAll("button"))
        .find(b => b.textContent === i18n.t("share.people.failures", { count: 1 }));
      expect(entry).toBeTruthy();
      await act(async () => entry!.click());
      await act(async () => button("share.people.retry").click());
    }
    expect(write.mock.calls.map(([args]) => args.shareId)).toEqual(partial ? ["s1","second","second"] : ["s1","second"]);
    expect(write.mock.calls[0][0].edits[person]).toMatchObject({ expectedRevision: 0, policy: { tokenPeriod: "lifetime" } });
    await closeWithHistory(() => button("common.done").click());
    expect(peopleButton(1)).toBeTruthy();
    expect(dialog().textContent).toContain(person);
  });

  it("removes only the confirmed manual grants, even for an email with a market seat", async () => {
    const seat = { ...assigned, id: "seat", name: "Seat", userGrants: {
      [person]: { ...assigned.userGrants[person], manager: "routerShareMarket" },
    } };
    const rows = [assigned, { ...assigned, id: "another", name: "Another" }, seat];
    await mount("owner", [], rows);
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(1).click());
    const more = Array.from(dialog().querySelectorAll("button")).filter(b =>
      b.getAttribute("aria-label") === i18n.t("bundleActions.more") + " · " + person);
    expect(more).toHaveLength(1);
    await act(async () => more[0].click());
    const write = vi.spyOn(shareApi, "updateUsers").mockImplementation(async ({ shareId }) =>
      normalizeShareRecord({ ...record, id: shareId })!);
    await act(async () => button("share.people.removeAll").click());
    expect(write).not.toHaveBeenCalled();
    const confirm = button("share.people.confirm");
    const notice = confirm.closest('[role="dialog"]')!.textContent;
    expect(notice).toContain(assigned.name);
    expect(notice).toContain("Another");
    expect(notice).not.toContain("Seat");
    await act(async () => confirm.click());
    expect(write.mock.calls.map(([args]) => args)).toEqual(["s1", "another"].map(shareId => ({
      shareId, edits: { [person]: { expectedRevision: 3, policy: null } },
    })));
  });

  it("opens the selected person's limits in the bound editor without writing their email to history", async () => {
    history.replaceState(null, "", "/?view=shares&tab=people");
    await mount("owner", [service], [assigned]);
    await act(async () => dialog().querySelector<HTMLButtonElement>("button[aria-expanded]")!.click());
    await act(async () => button("share.people.edit").click());
    await settle();
    expect(container.querySelector<HTMLInputElement>("#bundle-share-search")?.value).toBe(person);
    expect(decodeURIComponent(location.search) + JSON.stringify(history.state)).not.toContain(person);
  });

  it("copies a ready invitation from the person row and excludes private connection data", async () => {
    const healthy = { info: { healthy: true } } as Awaited<ReturnType<typeof shareApi.getTunnelStatus>>;
    vi.spyOn(shareApi, "getClientTunnelStatus").mockResolvedValue(healthy);
    vi.spyOn(shareApi, "getTunnelStatus").mockResolvedValue(healthy);
    let release!: () => void;
    const wait = new Promise<void>(resolve => { release = resolve; });
    const connect = vi.spyOn(shareApi, "getConnectInfo").mockImplementation(async () => {
      await wait;
      return {
        shareId: assigned.id, subdomain: assigned.subdomain, routerDomain: "router.example.test",
        snippets: [{ key: "hidden-value" }],
      } as unknown as Awaited<ReturnType<typeof shareApi.getConnectInfo>>;
    });
    const copy = vi.spyOn(clipboard, "copyText").mockResolvedValue(undefined);
    await mount("owner", [], [assigned]);
    await navigate(i18n.t("share.title"));
    await act(async () => peopleButton(1).click());
    await act(async () => button("share.invite.copy").click());
    expect(connect).toHaveBeenCalledOnce();
    client.setQueryData(shareKeys.list(), [normalizeShareRecord({ ...assigned, tokensUsed: 42 })]);
    await settle();
    await act(async () => release());
    await settle();
    expect(connect).toHaveBeenCalledOnce();
    expect(copy).toHaveBeenCalledOnce();
    expect(copy.mock.calls[0][0]).toContain(person);
    expect(copy.mock.calls[0][0]).not.toContain("hidden-value");
  });

  it("keeps the people controls out of tenant and read-only views", async () => {
    history.replaceState(null, "", "/?view=shares&tab=people");
    await mount("tenant", [service], [assigned]);
    expect(peopleButton(1)).toBeUndefined();
    await act(async () => root.render(<QueryClientProvider client={client}><SharePage readOnly /></QueryClientProvider>));
    await settle();
    expect(peopleButton(1)).toBeUndefined();
  });

  function mockRecent(first: UsageRequestPage) {
    vi.spyOn(usageApi, "recentShares").mockResolvedValue({ meta: first.meta, data: { [record.id]: first.data } });
  }

  it.each([true, false])("averages only timed share requests (has sample=%s)", async timed => {
    const base = page(Date.now()).data[0];
    const restart = { ...base, completedAtMs: base.startedAtMs + 77484756, endToEndDurationMs: 0,
      outcome: "interrupted", failureKind: "server_restarted" } as UsageRequest;
    const done = { ...base, requestId: "timed", completedAtMs: base.startedAtMs + 45, outcome: "success" } as UsageRequest;
    mockRecent({ ...page(1), data: timed ? [restart, done] : [restart] });
    await open();
    expect(dialog().textContent).toContain(timed ? "avg 45 ms" : "avg —");
    expect(dialog().textContent).not.toContain("— ms");
  });

  it.each([true, false])("dates the last failure and only highlights it when still the latest settled request (recovered=%s)", async recovered => {
    const now = Date.now();
    const failure = {
      ...page(now - 2 * 86400_000).data[0], outcome: "interrupted", failureKind: "server_restarted",
      failureClass: "unknown", requestId: "restart",
    } as UsageRequest;
    const success = { ...page(now - 60_000).data[0], outcome: "success", requestId: "done" } as UsageRequest;
    const first = {
      ...page(now), data: [
        { ...success, requestId: "running", outcome: "pending", startedAtMs: now },
        ...(recovered ? [success] : []), failure,
      ],
    } as UsageRequestPage;
    mockRecent(first);
    vi.spyOn(usageApi, "requests").mockResolvedValue(first);
    await open();
    const summary = dialog().querySelector("section span")!;
    expect.soft(summary.textContent).toContain("Last failure · 2 days ago · " + i18n.t("usage.serverRestarted"));
    expect.soft(summary.classList.contains("text-red-700")).toBe(!recovered);
    expect.soft(summary.classList.contains("dark:text-red-400")).toBe(!recovered);
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    expect.soft(dialog().querySelector("tbody tr:last-child")?.textContent).toContain(i18n.t("usage.serverRestarted"));
  });

  it("counts outcomes, explains the latest failure and opens the bound service from a share row", async () => {
    const request = {
      ...page(1700000000000).data[0], statusCode: 200, outcome: "upstream_error", shareId: record.id,
      bundleId: "unresolved-route", shareName: "Team", app: "codex", supportedApps: ["codex"],
      failureClass: "blocked", shareBlock: { reason: "share_parallel_limit", limit: 8 }, usageState: "observed",
      actualModel: "actual", requestedModel: "requested", inputTokens: 1700, outputTokens: 230,
      requestedReasoningEffort: "high", serviceTierDecision: "client_standard",
    } as UsageRequest;
    const first = {
      ...page(1), data: [
        { ...request, requestId: "running", outcome: "pending", shareBlock: undefined },
        request,
        { ...request, requestId: "older", shareBlock: undefined, serviceFailureReason: "network", startedAtMs: 100 },
        { ...request, requestId: "done", outcome: "success", shareBlock: undefined },
      ],
    } as UsageRequestPage;
    mockRecent(first);
    vi.spyOn(usageApi, "requests").mockResolvedValue(first);
    const get = vi.spyOn(usageApi, "request").mockResolvedValue({ data: request } as UsageResponse<UsageRequest>);
    await open();
    const card = dialog();
    expect(card.textContent).toContain(i18n.t("share.requestLogsSummary", { count: 4, success: 1, failed: 2, avg: 45 }));
    const reason = i18n.t("usage.blockReason.share_parallel_limit");
    expect(card.textContent).toContain(reason);
    expect(card.textContent).not.toContain(i18n.t("usage.serviceFailure.network"));
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    expect(card.querySelectorAll("thead th")).toHaveLength(6);
    const row = card.querySelectorAll<HTMLTableRowElement>("tbody tr")[1];
    expect.soft(row.textContent).toContain(reason + ": 8 (200)");
    expect.soft(row.classList.contains("max-lg:[&>td]:border-0")).toBe(true);
    expect(row.textContent).toContain("1,930");
    expect(row.textContent).toContain("actual");
    expect(row.textContent).not.toContain("high");
    expect(row.tabIndex).toBe(0);
    expect(row.getAttribute("aria-label")).toContain(new Date(request.startedAtMs).toLocaleString("en-US"));
    row.focus();
    await act(async () => { row.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true })); });
    await settle();
    expect(get).toHaveBeenCalledWith(request.requestId);
    expect.soft(document.body.textContent).toContain(i18n.t("usage.blockAction.share_parallel_limit") + ".");
    await act(async () => button("usage.openService").click());
    await settle();
    expect(dialog()).toBeNull();
    expect(container.querySelector("#bundle-title")?.textContent).toBe(service.name);
  });

  it("uses the recorded login type for a removed tenant service and returns to the same share row", async () => {
    const request = {
      ...page(1700000000000).data[0], app: "codex", supportedApps: ["codex"], shareId: record.id,
      bundleId: "removed", profileId: "codex.openai_oauth", outcome: "client_error", statusCode: 401,
      failureClass: "service", serviceFailureReason: "auth",
    } as UsageRequest;
    vi.spyOn(usageApi, "requests").mockResolvedValue({ ...page(1), data: [request] });
    vi.spyOn(usageApi, "request").mockResolvedValue({ data: request } as UsageResponse<UsageRequest>);
    await mount("tenant", [service], [record]);
    await navigate(i18n.t("share.title"));
    await settle();
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    const row = dialog().querySelector<HTMLTableRowElement>("tbody tr")!;
    await act(async () => row.click());
    await settle();
    const detail = document.querySelectorAll<HTMLElement>('[role="dialog"]')[1];
    expect(detail.textContent).toContain(i18n.t("health.advice.account"));
    expect(detail.textContent).not.toContain(i18n.t("usage.openService"));
    await act(async () => detail.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("common.close")}"]`)!.click());
    await settle();
    expect(document.activeElement).toBe(row);
    expect(button("share.requestLogsCollapse")).toBeTruthy();
  });

  it("shows only Codex and keeps the latest request across pages", async () => {
    const latest = Date.now() - 120_000;
    mockRecent(page(latest));
    const logs = vi.spyOn(usageApi, "requests").mockResolvedValueOnce(page(latest, "more"))
      .mockResolvedValue(page(latest - 86400_000));
    await open();
    const card = dialog();
    const recent = i18n.t("share.recentUse", { time: i18n.t("usage.minutesAgo", { count: 2 }) });
    expect(card.textContent).toContain("Codex");
    expect(card.textContent).not.toMatch(/Claude|Gemini/);
    expect(card.textContent?.split(bundle.name)).toHaveLength(2);
    expect(card.textContent).toContain(recent);
    expect(card.querySelector(`[title="${new Date(latest).toLocaleString("en-US")}"]`)).toBeTruthy();
    expect(card.textContent).toContain(i18n.t("share.requestsCount", { count: 13 }));
    expect(card.textContent).toContain(i18n.t("share.requestLogsSummary", { count: 1, success: 0, failed: 1, avg: 45 }));
    expect(card.textContent).not.toContain("∞");
    expect(card.querySelector('[role="progressbar"]')).toBeNull();
    expect(card.textContent).not.toContain(i18n.t("share.expiresAt"));
    expect(logs).not.toHaveBeenCalled();
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    await act(async () => button("share.requestLogsNext").click());
    await settle();
    expect(logs).toHaveBeenCalledTimes(2);
    expect(card.textContent).toContain(recent);
    expect(card.textContent).toContain(new Date(latest - 86400_000).toLocaleString("en-US"));
  });

  it("hides technical details until expanded and shows finite limits", async () => {
    vi.spyOn(usageApi, "requests").mockResolvedValue(page());
    const limited = { ...record, tokenLimit: 1000, expiresAt: Date.UTC(2028, 1, 3) };
    await mount("owner", [service], [limited]);
    await navigate(i18n.t("share.title"));
    const card = dialog();
    expect(card.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("50");
    expect(card.textContent).toContain(formatUtcDateTime(limited.expiresAt));
    const details = [i18n.t("share.routerNode"), record.ownerEmail, formatUtcDateTime(record.createdAtMs)];
    for (const value of details) expect(card.textContent).not.toContain(value);
    await act(async () => button("share.technicalInfo").click());
    for (const value of details) expect(card.textContent).toContain(value);
  });

  it.each([
    [13, "share.noRecentRequests"],
    [0, "share.noRequests"],
  ] as const)("shows the empty history message for count %i", async (count, key) => {
    vi.spyOn(usageApi, "requests").mockResolvedValue(page());
    await open(count);
    expect(dialog().textContent).toContain(i18n.t(key));
  });

  it("omits recent use while loading and after failure", async () => {
    let fail!: () => void;
    vi.spyOn(usageApi, "requests").mockRejectedValue(new Error("Busy"));
    vi.spyOn(usageApi, "recentShares").mockImplementation(() => new Promise((_, reject) => {
      fail = () => reject(new Error("Busy"));
    }));
    await open();
    const check = () => {
      for (const key of ["share.noRequests", "share.noRecentRequests", "share.requestLogsEmpty", "share.recentUse"]) {
        expect(dialog().textContent).not.toContain(i18n.t(key, { time: "" }).trim());
      }
    };
    check();
    await act(async () => fail());
    await settle();
    check();
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    expect(dialog().textContent).toContain(i18n.t("share.logsFailed"));
  });

  it("sorts failures first without counting paused services or editing missing services", async () => {
    vi.spyOn(usageApi, "requests").mockResolvedValue(page());
    vi.spyOn(shareApi, "getTunnelStatuses").mockResolvedValue({
      blocked: { requiresOwnerLogin: false, tunnelStatus: "blocked" },
    });
    const rows = ["paused", "blocked", "active", "rejected"].map(id => ({
      ...share, id, name: id, status: id === "paused" ? "paused" : "active",
      routerSync: { status: id === "rejected" ? id : "synced" },
    }));
    await mount("owner", [], rows);
    await navigate(i18n.t("share.title"));
    await settle();
    expect(Array.from(dialog().querySelectorAll("h3"), el => el.textContent)).toEqual(["blocked", "rejected", "paused", "active"]);
    expect(dialog().textContent).toContain(i18n.t("share.listCount", { count: 1 }));
    expect(button("share.editSharing")).toBeUndefined();
  });

  it("opens the matching service at its sharing section", async () => {
    vi.spyOn(usageApi, "requests").mockResolvedValue(page());
    await mount("owner", [{ ...service, id: "other", name: "Other" }, service], [record]);
    await navigate(i18n.t("share.title"));
    await act(async () => button("share.editSharing").click());
    await settle();
    expect(dialog()).toBeNull();
    expect(container.querySelector("#bundle-title")?.textContent).toBe(service.name);
    expect(container.querySelector("#bundle-nav-access")?.getAttribute("aria-selected")).toBe("true");
    expect(container.querySelector("#bundle-card-share")).toBeTruthy();
  });

  it("keeps the dirty editor when leaving is cancelled", async () => {
    vi.spyOn(usageApi, "requests").mockResolvedValue(page());
    window.history.replaceState(null, "", "/?view=shares&editBundle=other");
    await mount("owner", [{ ...service, id: "other", name: "Other" }, service], [record]);
    await settle();
    await act(async () => container.querySelector<HTMLButtonElement>("#bundle-nav-connection")!.click());
    const field = container.querySelector<HTMLInputElement>("#bundle-field-name")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "Draft");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => button("share.editSharing").click());
    await act(async () => button("provider.unsavedChanges.keepEditing").click());
    expect(container.querySelector<HTMLInputElement>("#bundle-field-name")?.value).toBe("Draft");
    expect(container.querySelector("#bundle-title")?.textContent).toBe("Draft");
  });

  it.each(["viewer", "owner"])("preserves shareScoped controls for %s", async role => {
    const email = role + "@example.test";
    vi.spyOn(routerAuth, "getRouterSessionStatus").mockResolvedValue({ authenticated: true, user: { id: role, email } });
    vi.spyOn(usageApi, "requests").mockResolvedValue(page(Date.now()));
    mockRecent(page(Date.now()));
    vi.stubGlobal("fetch", vi.fn(async () => Response.json([])));
    client.setQueryData(shareKeys.list(), [normalizeShareRecord(record)]);
    const resolveService = vi.fn();
    await act(async () => root.render(
      <QueryClientProvider client={client}>
        <SharePage shareScoped readOnly={false} resolveService={resolveService} />
      </QueryClientProvider>,
    ));
    await settle();
    expect(container.textContent).toContain(i18n.t(role === "owner" ? "share.routerOwner.signedInOwner" : "share.routerOwner.signedInReadOnly",
      { email, owner: record.ownerEmail }));
    expect(resolveService).not.toHaveBeenCalled();
    expect(peopleButton(0)).toBeUndefined();
    await act(async () => button("share.requestLogsExpand").click());
    await settle();
    expect(container.querySelector("tbody tr")?.tabIndex).toBe(-1);
    expect(button("common.logout")).toBeTruthy();
    for (const key of ["editSharing", "enable", "disable", "resetUsage", "delete"]) {
      expect(button("share." + key)).toBeUndefined();
    }
  });
});
