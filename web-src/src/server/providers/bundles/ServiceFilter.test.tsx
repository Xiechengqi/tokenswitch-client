import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ServerApp from "@/ServerApp";
import i18n from "@/i18n";
import { WorkspaceScope, OWNER_SCOPE } from "@/lib/workspaceScope";
import { providerHealthKeys } from "@/lib/query/providerHealth";
import { providerHealthApi } from "@/lib/api/providerHealth";
import { serviceAlertsKey } from "@/lib/query/serviceAlerts";

const bundles = ["A", "B", "C"].map(id => ({
  id, name: id, familyId: id === "C" ? "family.openai_api_key" : "family.custom_http",
  testApp: "codex", enabledApps: ["codex"], supportedApps: ["codex"],
  surfaces: { codex: { app: "codex", providerType: "custom",
    provider: { id: "p" + id, name: id, settingsConfig: {} } } },
}));
const failed = { status: "unhealthy", probe_support: "supported", failure_reason: "network" };
const connected = { enabled: true, shareStatus: "active", status: "healthy", tunnelStatus: "connected" };
const health = {
  overall: "healthy", issueCount: 0, shareIssueCount: 0, router: { status: "healthy", registered: true },
  clientTunnel: { status: "healthy", connectivityStatus: "connected" },
  shares: [
    { ...connected, name: "First", id: "1" },
    { ...connected, name: "Second", id: "2", enabled: false, shareStatus: "paused", tunnelStatus: "stopped" },
  ],
};
const usage = { isLoading: false };
vi.mock("@/lib/query/providerBundles", () => ({ useProviderBundlesQuery: () => ({ data: bundles }) }));
vi.mock("@/lib/query/usage", () => ({ useProviderBundles: () => usage, useUsageOverview: () => ({}) }));
vi.mock("@/lib/query", async original => ({
  ...await original<object>(), useManagedAccountsQuery: () => ({ data: [] }), useSharesQuery: () => ({}),
  useSettingsQuery: () => ({}), useClientTunnelQuery: () => ({}),
  useShareHealthQuery: () => ({ data: health }),
}));
vi.mock("@/hooks/useSettings", () => ({ useSettings: () => ({ resetSettings: vi.fn() }) }));
vi.mock("@/components/share/ShareRouterSelector", () => ({
  ShareRouterSelector: ({ onChange }: { onChange: (v: string) => void }) =>
    <button onClick={() => onChange("new.example.org")}>Edit router</button>,
}));

let root: Root;
let host: HTMLElement;
let client: QueryClient;
const buttons = () => [...document.querySelectorAll("button")];
const button = (text: string) => buttons().find(b => b.textContent === text);
const trouble = () => buttons().find(b => /^异常 \d+$/.test(b.textContent ?? ""));
const cards = () => [...host.querySelectorAll("article h2")].map(el => el.textContent);
const click = async (el?: HTMLElement) => {
  expect(el).toBeDefined();
  await act(async () => el!.click());
};
const update = async (ids: string) => {
  await act(async () => {
    client.setQueryData(providerHealthKeys.app("codex"), Object.fromEntries([...ids].map(id => ["p" + id, failed])));
    await new Promise(resolve => setTimeout(resolve, 5));
  });
};

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("zh");
  client = new QueryClient();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(providerHealthApi, "list").mockResolvedValue([]);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  client.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});
async function mount(allowed = true) {
  await act(async () => root.render(<QueryClientProvider client={client}>
    <WorkspaceScope.Provider value={allowed ? OWNER_SCOPE : { role: "tenant", commands: new Set() }}>
      <ServerApp enableWebTerminal={false} />
    </WorkspaceScope.Provider>
  </QueryClientProvider>));
}
async function openSettings() {
  await click(host.querySelector<HTMLButtonElement>('button[aria-label="设置"]')!);
  const tab = buttons().find(b => b.role === "tab" && b.textContent === i18n.t("settings.tabShare"))!;
  await act(async () => { tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true })); });
  return document.querySelector<HTMLElement>('[role="tabpanel"] button:has(svg.lucide-activity)')!;
}

it("combines type and trouble, resets both on All or recovery and reads the app once", async () => {
  await mount();
  expect(trouble()).toBeUndefined();
  await update("AC");
  expect(trouble()?.textContent).toBe("异常 2");
  await click(trouble());
  expect(trouble()?.getAttribute("aria-pressed")).toBe("true");
  expect(cards()).toEqual(["A", "C"]);
  const family = () => host.querySelector<HTMLButtonElement>('[role="group"] button[title$="(2)"]')!;
  await click(family());
  expect(cards()).toEqual(["A"]);
  await click(button("全部"));
  expect(cards()).toEqual(["A", "B", "C"]);
  await click(family());
  await click(trouble());
  await update("");
  expect(trouble()).toBeUndefined();
  expect(cards()).toEqual(["A", "B", "C"]);
  await update("C");
  expect(trouble()?.getAttribute("aria-pressed")).toBe("false");
  expect(providerHealthApi.list).toHaveBeenCalledExactlyOnceWith("codex");
});

it("offers alerts next to the trouble filter until they are set", async () => {
  const settings = (channel: object | null) => ({ channel, notifyQuota: false, lastSentAtMs: null, lastFailure: null });
  client.setDefaultOptions({ queries: { staleTime: Infinity } });
  client.setQueryData(serviceAlertsKey, settings(null));
  await mount();
  expect(button("异常时通知我")).toBeUndefined();
  await update("A");
  expect(trouble()?.nextElementSibling).toBe(button("异常时通知我"));
  await act(async () => {
    client.setQueryData(serviceAlertsKey, settings({ type: "bark", host: "api.day.app", tail: "" }));
    await new Promise(resolve => setTimeout(resolve, 5));
  });
  expect(button("异常时通知我")).toBeUndefined();
});

it("waits for the initial usage load before showing a count", async () => {
  await update("A");
  usage.isLoading = true;
  try {
    await mount();
    expect(trouble()).toBeUndefined();
  } finally {
    usage.isLoading = false;
  }
  await mount();
  expect(trouble()?.textContent).toBe("异常 1");
});

it("ignores cached probes without permission", async () => {
  await update("AC");
  await mount(false);
  expect(trouble()).toBeUndefined();
  expect(providerHealthApi.list).not.toHaveBeenCalled();
  await mount();
  expect(trouble()?.textContent).toBe("异常 2");
});

it.each([false, true])("shows service failures alongside connections and guards View (dirty %s)", async dirty => {
  await update("AC");
  await mount();
  await click(host.querySelector<HTMLButtonElement>('[role="group"] button[title$="(2)"]')!);
  const main = host.querySelector("main")!;
  main.scrollTop = 400;
  const trigger = await openSettings();
  expect(trigger.textContent).toContain("连接状态都已连上 · 2 个服务异常");
  await click(trigger);
  const panel = document.querySelector('[role="tabpanel"][data-state="active"]')!;
  expect(panel.textContent).toContain("这里只检查和 Router 的连接，不检查服务本身能不能用。");
  expect(panel.textContent).toContain("有 2 个服务异常");
  expect(panel.textContent).toContain("1 个已连上 · 1 个已暂停");
  expect(panel.textContent).not.toMatch(/active|connected|paused|stopped/);
  expect(panel.textContent).toContain("First已连上Second已暂停");
  if (dirty) {
    await click(buttons().find(b => b.querySelector("h3")?.textContent === "Router"));
    await click(button("Edit router"));
  }
  await click(button("查看"));
  if (dirty) {
    await click(button("继续编辑"));
    expect(main.scrollTop).toBe(400);
    expect(trouble()?.getAttribute("aria-pressed")).toBe("false");
    await click(button("查看"));
    await click(button("放弃更改"));
  }
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(main.scrollTop).toBe(0);
  expect(cards()).toEqual(["A", "C"]);
  expect(trouble()?.getAttribute("aria-pressed")).toBe("true");
});

it("counts only connected shares and explains retries and missing runtime", async () => {
  const shares = health.shares;
  Object.assign(health, { overall: "warning", issueCount: 2, shareIssueCount: 2, shares: [
    shares[0],
    { ...connected, id: "2", name: "Retry", status: "warning", tunnelStatus: "retrying" },
    { ...connected, id: "3", name: "Missing", status: "warning", tunnelStatus: null },
  ] });
  try {
    await mount();
    await click(await openSettings());
    const panel = document.querySelector('[role="tabpanel"][data-state="active"]')!;
    expect(panel.textContent).toContain("1 个已连上First已连上Retry需关注重试中Missing需关注未连接");
  } finally {
    Object.assign(health, { overall: "healthy", issueCount: 0, shareIssueCount: 0, shares });
  }
});

it.each([
  ["zh", 2, "2 项需要处理"], ["zh-TW", 2, "2 項需要處理"],
  ["en", 1, "1 item needs attention"], ["en", 2, "2 items need attention"],
  ["ja", 2, "対応が必要な項目 2 件"],
] as const)("describes all issues in %s (%i)", (lng, count, label) => {
  expect(i18n.t("settings.share.health.overall.warning", { lng, count })).toBe(label);
});

it("translates tunnel states, preserves unknown titles and original errors", async () => {
  const shares = health.shares;
  Object.assign(health, { overall: "warning", issueCount: 3, shareIssueCount: 3, shares: [
    { ...connected, id: "1", name: "One", status: "warning", tunnelStatus: "renewal_retrying", tunnelError: "error-42" },
    { ...connected, id: "2", name: "Two", status: "warning", shareStatus: "expired", enabled: false, tunnelStatus: "future" },
    { ...connected, id: "3", name: "Three", status: "warning", shareStatus: "custom", tunnelStatus: null },
  ] });
  try {
    await mount();
    await click(await openSettings());
    const panel = document.querySelector('[role="tabpanel"][data-state="active"]')!;
    expect(panel.textContent).not.toMatch(/active|connected|renewal_retrying|expired|future|custom/);
    expect(panel.textContent?.match(/3 项需要处理/g)).toHaveLength(2);
    expect(panel.textContent).toContain("重试续期");
    expect(panel.textContent).toContain("error-42");
    for (const raw of ["future", "custom"]) expect(panel.querySelector('[title="' + raw + '"]')?.textContent).toBe("未知");
  } finally {
    Object.assign(health, { overall: "healthy", issueCount: 0, shareIssueCount: 0, shares });
  }
});

it.each(["zh", "zh-TW", "en", "ja"])("has connection and filter copy in %s without fallback", lang => {
  const keys = ["health.filter", "settings.share.sections.health.title",
    ...["scope", "serviceCount", "serviceAlert", "view", "overall.healthy", "overall.warning",
      "shares.summary", "shares.paused", "connected", "notConnected", "states.renewal_retrying"].map(k => "settings.share.health." + k)];
  const states = i18n.getResource("zh", "translation", "settings.share.health.states");
  for (const state of Object.keys(states ?? {})) keys.push("settings.share.health.states." + state);
  for (const key of keys) expect(i18n.getResource(lang, "translation", key), key).toBeTruthy();
});
