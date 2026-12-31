import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { invokeCommand } from "@/lib/runtime";
import { WorkspaceScope, OWNER_SCOPE } from "@/lib/workspaceScope";
import { providerHealthKeys } from "@/lib/query/providerHealth";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleUsage } from "@/types/usage";
import type { ProviderHealth } from "@/types/proxy";
import { BundleHealth, ProviderBundleCard } from "./ProviderBundleCard";

vi.mock("@/lib/runtime", async (original) => ({ ...await original<object>(), invokeCommand: vi.fn() }));
const invoke = vi.mocked(invokeCommand);
const diagnose = vi.fn();
const openUsage = vi.fn();
const noop = () => {};
const key = providerHealthKeys.app("codex");
let root: Root;
let host: HTMLElement;
let client: QueryClient;
beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("zh");
  client = new QueryClient();
  host = document.createElement("div");
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

const failure = {
  provider_id: "p", status: "unhealthy", failure_reason: "network", probe_support: "supported",
  source: "internal-cycle", last_error: "raw error", checked_at: String(Date.now() - 180000),
} as ProviderHealth;

async function render(health: Partial<ProviderHealth> = {}, opts: {
  expired?: boolean; streak?: boolean | "unknown" | "response"; tenant?: boolean; overview?: boolean; custom?: boolean;
} = {}) {
  const authBinding = opts.expired ? { accountId: "a", authIdentityGeneration: 1 } : undefined;
  const bundle = {
    id: "b", name: "Service", familyId: "family.custom", enabledApps: ["codex"], supportedApps: ["codex"],
    testApp: "codex", surfaces: { codex: {
      app: "codex", providerType: "codex_oauth", provider: { id: "p", name: "Service", settingsConfig: {}, meta: { authBinding } },
      profileId: opts.custom ? "codex.custom_http" : "codex.devin_oauth",
    } },
  } as unknown as ProviderBundleView;
  const accounts = [{ id: "a", provider: "codex_oauth", authIdentityGeneration: 1, requiresReauthorization: true }] as ManagedAuthAccount[];
  const usage = opts.streak ? { surfaces: [{
    app: "codex", failing: { count: 5, reason: opts.streak === true ? "quota" : opts.streak, lastAtMs: Date.now() },
  }] } as ProviderBundleUsage : undefined;
  const scope = opts.tenant ? { role: "tenant" as const, commands: new Set(["get_provider_health"]) } : OWNER_SCOPE;
  await act(async () => {
    client.setQueryData(key, { p: { ...failure, ...health } });
    root.render(<QueryClientProvider client={client}>
      <WorkspaceScope.Provider value={scope}>
        {opts.overview ? <BundleHealth bundle={bundle} /> :
          <ProviderBundleCard bundle={bundle} accounts={accounts} usage={usage} onDiagnose={diagnose} onOpenUsage={openUsage}
            onClients={noop} onDelete={noop} onDuplicate={noop} onPrepareAccess={noop} />}
      </WorkspaceScope.Provider>
    </QueryClientProvider>);
  });
}
const button = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent === label);
const notice = () => host.querySelector('[role="status"]');

it("links failed requests to the exact reason and distinguishes them from checks", async () => {
  for (const streak of ["unknown", "response"] as const) {
    await render({ status: "healthy" }, { custom: true, streak });
    expect(notice()?.textContent).toContain(streak === "unknown" ? "原因不明" : "对方返回的内容无法识别");
    expect(notice()?.textContent).toContain(streak === "unknown" ? "先到诊断里再测一次" : "检查接口地址和接口类型，可能填成了网页地址。");
    expect(host.textContent).not.toContain("检测没通过");
    button("查看失败记录")!.click();
    expect(openUsage).toHaveBeenLastCalledWith({ bundleId: "b", app: "codex", outcome: "failed", failure: streak });
  }
  await render({ failure_reason: "response" });
  expect(notice()?.textContent).toContain("稍后重新检测。如果一直这样，请联系对方客服。");
});

it("explains every probe failure with a next step and relative time", async () => {
  for (const reason of ["auth", "quota", "rate_limit", "timeout", "network", "upstream", "local", "model", "incomplete", "rejected", "unknown"] as const) {
    await render({ failure_reason: reason });
    expect(notice()?.textContent).toContain(i18n.t("usage.serviceFailure." + reason));
    expect(notice()?.textContent).toContain(i18n.t("health.advice." + (["auth", "local"].includes(reason) ? "account" : reason)));
    expect(notice()?.textContent).toContain("3 分钟前");
    expect(button("重新检测")?.title).toContain("额度");
  }
  await render({ failure_reason: "auth" }, { custom: true });
  expect(notice()?.textContent).toContain("检查密钥");
  await render({}, { custom: true });
  expect(notice()?.textContent).toContain("检查地址");
});

it("keeps pending checks amber and opens the same details from the badge and link", async () => {
  await render({ confirmation_pending: true });
  expect(host.textContent).not.toContain("异常");
  expect(notice()?.querySelector(".text-amber-700")?.textContent).toContain("等待再次检测：网络连不上");
  expect(notice()?.textContent).not.toContain("检查地址");
  expect(host.innerHTML).not.toMatch(/internal-cycle|raw error/);
  button("待复查")!.click();
  button("查看详情")!.click();
  expect(diagnose).toHaveBeenCalledTimes(2);
  await render({}, { overview: true });
  expect(host.textContent).toContain("异常网络连不上");
});

it("prioritizes failed requests and expired accounts over probe failures", async () => {
  await render({}, { streak: true });
  expect(notice()?.textContent).toContain("额度已用完");
  expect(button("重新检测")).toBeUndefined();
  await render({}, { expired: true });
  expect(notice()?.textContent).toContain(i18n.t("accountRepair.stopped"));
  expect(button("重新检测")).toBeUndefined();
});

it("hides checks without permission or support and adds no row for successful checks", async () => {
  for (const status of ["healthy", "degraded"] as const) {
    await render({ status });
    expect(notice()).toBeNull();
  }
  await render({ status: "unknown", probe_support: "unsupported" });
  expect(notice()).toBeNull();
  expect(button("暂不支持检测")).toBeDefined();
  await render({}, { tenant: true });
  expect(button("重新检测")).toBeUndefined();
  await render({ status: "unknown" }, { custom: true });
  expect(button("现在检测")).toBeUndefined();
});

it("runs one saved model check and immediately refreshes the card", async () => {
  await render({ status: "unknown", checked_at: null, last_error: "provider has not been health checked" });
  expect(host.innerHTML).not.toContain("provider has not been health checked");
  expect(notice()?.textContent).toContain("还没检测");
  const run = button("现在检测")!;
  let finish!: () => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ status: "operational", success: true });
  })).mockResolvedValueOnce([{ ...failure, status: "healthy", failure_reason: null }]);
  await act(async () => { run.click(); run.click(); });
  expect(invoke).toHaveBeenCalledExactlyOnceWith("model_test_provider", { appType: "codex", providerId: "p" });
  expect(button("检测中…")?.disabled).toBe(true);
  await act(async () => { finish(); await new Promise(resolve => setTimeout(resolve, 10)); });
  expect(invoke).toHaveBeenLastCalledWith("get_provider_health", { appType: "codex" });
  expect(button("正常")).toBeDefined();
  expect(notice()).toBeNull();
});
