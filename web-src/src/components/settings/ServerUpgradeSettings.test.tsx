import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HttpResponseError } from "@/lib/runtime";
import i18n from "@/i18n";
import { WorkspaceScope } from "@/lib/workspaceScope";
import { ServerUpgradePolicySettings } from "./ServerUpgradePolicySettings";
import { ServerVersionSettings } from "./ServerVersionSettings";

const [version, check, fallback] = vi.hoisted(() => [vi.fn(), vi.fn(), vi.fn()]);
vi.mock("@/lib/server-legacy-api", () => ({ loadAdminRuntimeVersionInfo: version, loadAdminVersionInfo: check, loadBuildInfo: fallback }));
vi.mock("@/lib/query/upgradePolicy", () => ({
  useUpgradePolicyQuery: () => ({ policy: { autoUpgradeEnabled: auto, autoUpgradeCheckIntervalMinutes: 60 } }),
  useSaveUpgradePolicyMutation: () => ({}),
}));
vi.mock("@/lib/query/marketWorkspace", () => ({
  useMarketWorkspaceQuery: () => ({ data: { autoUpgradeEnabled: true, autoUpgradeCheckIntervalMinutes: 60 } }),
  useSaveTenantUpgradePolicyMutation: () => ({}),
}));
vi.mock("@/lib/api", () => ({ settingsApi: {} }));

let auto = true;
const build = {
  commitId: "1234567", rollbackAvailable: true, processInstanceId: "instance",
  uptimeSecs: 30, latest: {}, activeRequests: 99,
};
let host: HTMLDivElement;
let root: Root;
let queries: QueryClient;
beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  await i18n.changeLanguage("zh");
  auto = true;
  check.mockReset();
  version.mockReset().mockResolvedValue(build);
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  queries = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } });
});
afterEach(async () => {
  await act(async () => root.unmount());
  queries.clear();
  host.remove();
});

async function render(node: ReactNode) {
  await act(async () => root.render(
    <QueryClientProvider client={queries}>{node}</QueryClientProvider>,
  ));
}

const waiting = {
  status: "waiting", commitId: "abc123456789", deadline: new Date(2026, 11, 30, 6).toISOString(),
};
const skipped = { status: "skipped", commitId: "abc123456789", at: "2026-12-29T00:00:00Z" };

describe("upgrade policy", () => {
  it.each([
    ["waiting", waiting, 3, "等 3 个请求结束后自动重启，最迟 12/30 06:00"],
    ["imminent restart", waiting, 0, "即将自动重启，最迟 12/30 06:00"],
    ["failed start", { ...skipped, reason: "failed" }, 0, "没能启动，已退回"],
    ["rollback", { ...skipped, reason: "rolledBack" }, 0, "不会自动装回版本 abc1234"],
  ] as const)("shows %s while collapsed", async (_, autoUpgrade, activeRequests, text) => {
    queries.setQueryData(["adminVersion"], { autoUpgrade, activeRequests });
    await render(<ServerUpgradePolicySettings />);
    const trigger = host.querySelector('[aria-expanded="false"]');
    expect(trigger?.textContent).toContain(text);
    expect(trigger?.textContent).toContain("abc1234");
    expect(trigger?.textContent).not.toContain("abc123456789");
  });

  it("uses the version card response and updates the count while collapsed", async () => {
    version.mockResolvedValueOnce({ ...build, autoUpgrade: waiting, activeRequests: 2 });
    await render(<ServerVersionSettings />);
    const trigger = host.querySelector("h3 button")!;
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(trigger.textContent).toContain("等 2 个请求");
    expect(version).toHaveBeenCalledTimes(1);
    await act(async () => {
      queries.setQueryData(["adminVersion"], { autoUpgrade: waiting, activeRequests: 0 });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(trigger.textContent).toContain("即将自动重启");
  });

  it.each([1360, 390])("keeps the tenant status shrinkable and wrappable at %i px", async (width) => {
    host.style.width = width + "px";
    queries.setQueryData(["adminVersion"], { build: {}, autoUpgrade: waiting, activeRequests: 20 });
    await render(
      <WorkspaceScope.Provider value={{ role: "tenant", commands: new Set() }}>
        <ServerUpgradePolicySettings />
      </WorkspaceScope.Provider>,
    );
    const line = host.querySelector("button p")!;
    expect(line.textContent).toContain("20 个请求");
    expect(line.className).toContain("whitespace-normal");
    expect(line.className).toContain("[overflow-wrap:anywhere]");
    expect(line.parentElement?.className).toContain("min-w-0");
    expect(line.closest("button")?.className).toContain("min-w-0");
  });

  it("shows no extra status for an older server", async () => {
    queries.setQueryData(["adminVersion"], {});
    await render(<ServerUpgradePolicySettings />);
    expect(host.querySelector("button p")?.textContent).toBe(i18n.t("settings.upgradePolicy.description"));
  });

  it.each(["zh", "zh-TW", "en", "ja"])("includes all messages in %s without fallback", (language) => {
    const { serverVersion, upgradePolicy } = i18n.getResourceBundle(language, "translation").settings;
    for (const key of ["waiting", "restarting", "failed", "rolledBack"]) {
      expect(upgradePolicy[key]).toContain("{{commit}}");
    }
    expect(upgradePolicy.autoUpgradeDescription).toContain("6");
    expect(serverVersion.interruptionWarning).toContain("{{count}}");
    expect(serverVersion.interruptionWarning).toContain("40");
    expect(serverVersion.rollbackConfirmMessage).not.toMatch(/binary|二进制|二進位|バイナリ|\/tmp/);
  });
});

describe.each(["restart", "upgrade", "rollback"])("%s confirmation", (action) => {
  it.each(["active", "idle", "failed", "missing"])("uses only the fresh count when %s", async (result) => {
    version.mockResolvedValueOnce({ ...build, latest: newer });
    await render(<ServerVersionSettings />);
    const button = Array.from(host.querySelectorAll("button")).find(
      (button) => button.textContent === i18n.t("settings.serverVersion." + action),
    )!;
    version.mockClear();
    if (result === "failed") version.mockRejectedValueOnce(new Error("offline"));
    else version.mockResolvedValueOnce({ activeRequests: result === "active" ? 3 : result === "idle" ? 0 : undefined });
    await act(async () => button.click());
    expect(version).toHaveBeenCalledTimes(1);
    const dialog = document.querySelector('[role="dialog"]')!;
    expect(dialog.className).toContain("w-full");
    expect(dialog.className).toContain("max-w-sm");
    expect(dialog.textContent).toContain(i18n.t("settings.serverVersion." + action + "ConfirmMessage"));
    if (result === "active") {
      expect(dialog.textContent).toContain("现在有 3 个请求在进行，40 秒内没结束的会被中断。");
    } else {
      expect(dialog.textContent).not.toContain("40 秒");
    }
    expect(dialog.textContent).not.toContain("99 个请求");
  });
});

const newer = { commitId: "abcdef123456", available: true, updateAvailable: true };
const buttonFor = (key: string) => Array.from(host.querySelectorAll("button")).find(b => b.textContent === i18n.t(key));

describe("version display", () => {
  it("makes restart primary only when an update is waiting", async () => {
    version.mockResolvedValueOnce({ ...build, restartPending: true });
    await render(<ServerVersionSettings />);
    expect(buttonFor("settings.serverVersion.restart")?.classList.contains("bg-primary")).toBe(true);
    expect(buttonFor("settings.serverVersion.rollback")?.classList.contains("bg-primary")).toBe(false);
  });

  it.each([false, true])("offers only a local retry after a failed read (cached=%s)", async cached => {
    if (cached) queries.setQueryData(["adminVersion"], { ...build, latest: newer });
    version.mockRejectedValueOnce(new Error("unavailable"));
    await render(<ServerVersionSettings />);
    expect(host.textContent).toContain("没读到版本");
    expect(host.textContent).not.toContain("--");
    for (const key of ["checkForUpdates", "serverVersion.restart", "serverVersion.rollback", "serverVersion.upgrade"]) {
      expect(buttonFor("settings." + key)).toBeUndefined();
    }
    expect(Array.from(host.querySelectorAll("button")).filter(b => b.textContent === "重试")).toHaveLength(1);
    await act(async () => buttonFor("common.retry")!.click());
    expect(buttonFor("settings.checkForUpdates")).toBeTruthy();
    expect(check).not.toHaveBeenCalled();
  });

  it.each([true, false])("uses the GitHub network code independent of diagnostic text (network=%s)", async network => {
    await render(<ServerVersionSettings />);
    const error = network ? "diagnostic" : "fetch latest release commit failed: error sending request";
    check.mockResolvedValueOnce({ ...build, latest: {
      available: false, error, errorCode: network ? "github_network" : undefined,
    } });
    await act(async () => buttonFor("settings.checkForUpdates")!.click());
    const alert = host.querySelector('[role="alert"]')!.textContent!;
    expect(alert.includes("连不上 GitHub。请检查这台机器的网络后重试。")).toBe(network);
    expect(alert).not.toContain(error);
    expect(buttonFor("common.retry")).toBeTruthy();
    await act(async () => buttonFor("settings.technicalInfo")!.click());
    expect(host.querySelector("pre")?.textContent).toContain(error);
  });

  it("uses local dates, hides details, and offers upgrade after a successful retry", async () => {
    const commitTime = new Date(2027, 0, 1, 0, 5).toISOString();
    version.mockResolvedValueOnce({ ...build, commitId: "123456789abc", commitTime });
    await render(<ServerVersionSettings />);
    expect(host.textContent).toContain("2027-01-01 的版本（12345678）");
    expect(host.textContent).not.toMatch(/PID|rustc/);
    expect(buttonFor("settings.serverVersion.upgrade")).toBeUndefined();
    check.mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce({ ...build, latest: newer });
    await act(async () => buttonFor("settings.checkForUpdates")!.click());
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("检查更新失败");
    await act(async () => buttonFor("common.retry")!.click());
    expect(host.textContent).toContain("有新版：abcdef12");
    expect(buttonFor("settings.serverVersion.upgrade")).toBeTruthy();
    expect(buttonFor("settings.serverVersion.rollback")).toBeTruthy();
    await act(async () => buttonFor("settings.technicalInfo")!.click());
    expect(host.textContent).toContain("rustc");
    expect(buttonFor("common.copy")).toBeTruthy();
  });

  it.each([
    [{ latest: { ...newer, updateAvailable: false } }, "已经是最新版"],
    [{ latest: newer, restartPending: true }, "重启"],
    [{ latest: newer, upgradeCapable: false }, "无法"],
    [{ latest: { ...newer, error: "failed" } }, "检查更新失败"],
  ] as const)("honors cached state %o", async (state, label) => {
    version.mockResolvedValueOnce({ ...build, ...state });
    await render(<ServerVersionSettings />);
    expect(host.textContent).toContain(label);
    expect(buttonFor("settings.serverVersion.upgrade")).toBeUndefined();
    expect(buttonFor("settings.serverVersion.rollback")).toBeTruthy();
    expect(check).not.toHaveBeenCalled();
  });

  it("keeps tenant upgrade available and delegates only to the host", async () => {
    version.mockResolvedValueOnce({ ...build, latest: newer });
    await render(<WorkspaceScope.Provider value={{ role: "tenant", commands: new Set() }}>
      <ServerVersionSettings />
    </WorkspaceScope.Provider>);
    expect(buttonFor("settings.serverVersion.upgrade")?.disabled).toBe(false);
    await act(async () => host.querySelector<HTMLButtonElement>("h3 button")!.click());
    expect(host.querySelector<HTMLButtonElement>('[role="switch"]')?.disabled).toBe(true);
  });

  it("offers a confirmed upgrade when a lease only returns nested build data", async () => {
    const lease = { build: { commitId: "abcd12345678" }, activeRequests: 0 };
    version.mockResolvedValueOnce(lease);
    check.mockResolvedValueOnce(lease);
    await render(<WorkspaceScope.Provider value={{ role: "tenant", commands: new Set() }}>
      <ServerVersionSettings />
    </WorkspaceScope.Provider>);
    expect(host.textContent).toContain("abcd1234");
    expect(buttonFor("settings.serverVersion.upgrade")).toBeUndefined();
    await act(async () => buttonFor("settings.checkForUpdates")!.click());
    expect(buttonFor("settings.serverVersion.upgrade")?.disabled).toBe(false);
    expect(host.textContent).not.toContain("已经是最新版");
  });

  it("can still check for updates from basic build information", async () => {
    version.mockRejectedValueOnce(new HttpResponseError("unsupported", 501));
    fallback.mockResolvedValueOnce(build);
    await render(<ServerVersionSettings />);
    expect(host.textContent).toContain(i18n.t("settings.serverVersion.adminFallbackHint"));
    check.mockResolvedValueOnce({ ...build, latest: newer, upgradeCapable: true });
    await act(async () => buttonFor("settings.checkForUpdates")!.click());
    expect(buttonFor("settings.serverVersion.upgrade")?.disabled).toBe(false);
  });

  it("only shows the interval with automatic upgrades enabled", async () => {
    auto = false;
    await render(<ServerUpgradePolicySettings />);
    await act(async () => host.querySelector<HTMLButtonElement>("h3 button")!.click());
    expect(host.querySelector("input[type=number]")).toBeNull();
    auto = true;
    await render(<ServerUpgradePolicySettings />);
    expect(host.querySelector("input[type=number]")).toBeTruthy();
  });
});
