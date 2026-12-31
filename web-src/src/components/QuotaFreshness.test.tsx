import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { SubscriptionQuota } from "@/types/subscription";
import { refreshOauthQuotaAndReload } from "@/lib/query/oauthQuotaSnapshot";
import { SubscriptionQuotaView } from "./SubscriptionQuotaFooter";
import CopilotQuotaFooter from "./CopilotQuotaFooter";
import KiroOauthQuotaFooter from "./KiroOauthQuotaFooter";

const mocks = vi.hoisted(() => ({ quota: undefined as SubscriptionQuota | undefined, toast: vi.fn() }));
vi.mock("sonner", () => ({ toast: { error: mocks.toast } }));
vi.mock("@/lib/query/copilot", () => ({ useCopilotQuota: () => ({ data: mocks.quota }) }));
vi.mock("@/lib/query/subscription", () => ({ useKiroOauthQuota: () => ({ data: mocks.quota }) }));

const hour = 3600000;
const now = Date.UTC(2026, 11, 31);
function sample(): SubscriptionQuota {
  return {
    tool: "claude_oauth", success: true, credentialStatus: "valid", credentialMessage: "Pro",
    queriedAt: now - 48 * hour, extraUsage: null, error: null,
    tiers: [
      { name: "five_hour", utilization: 100, resetsAt: null },
      { name: "seven_day", utilization: 31, resetsAt: null },
    ],
  };
}
function view(quota: SubscriptionQuota, refetch = vi.fn()) {
  return <SubscriptionQuotaView quota={quota} loading={false} refetch={refetch} appIdForExpiredHint={quota.tool} inline />;
}
beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers();
  vi.setSystemTime(now);
  await i18n.changeLanguage("zh");
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.clearAllMocks(); });

it("hides only reset windows and announces stale values without traffic-light colors", () => {
  const html = renderToStaticMarkup(view(sample()));
  expect(html).toContain("2 天前的数据");
  expect(html).toContain("已重置，等待更新");
  expect(html).not.toMatch(/100%|bg-emerald|bg-red|bg-amber/);
  expect(html).toMatch(/aria-valuetext="[^"]*31%[^"]*2 天前的数据/);
  expect(html.match(/role="meter"/g)).toHaveLength(1);
});

it("updates on the display clock and clears a failed refresh on a new snapshot", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  const quota = sample();
  quota.queriedAt = now;
  quota.tiers[0].resetsAt = new Date(now + 20000).toISOString();
  quota.refreshFailure = { reason: "network", atMs: now };
  const refetch = vi.fn(() => refreshOauthQuotaAndReload(
    async () => { throw Error("private detail"); }, async () => ({ data: quota }),
  ));
  try {
    await act(async () => root.render(view(quota, refetch)));
    expect(container.textContent).toContain("没更新成功：网络连不上");
    expect(container.innerHTML).not.toMatch(/bg-emerald|bg-red/);
    await act(async () => container.querySelector("button")!.click());
    expect(mocks.toast).toHaveBeenCalledWith("额度没更新成功：网络连不上");
    await act(async () => vi.advanceTimersByTime(30000));
    expect(container.textContent).not.toContain("100%");
    expect(container.textContent).toContain("已重置，等待更新");
    expect(refetch).toHaveBeenCalledOnce();
    await act(async () => root.render(view({ ...quota, refreshFailure: undefined, queriedAt: Date.now() })));
    expect(container.textContent).not.toContain("没更新成功");
    expect(container.innerHTML).toContain("bg-emerald");
  } finally { await act(async () => root.unmount()); }
});

it.each([
  ["rate_limited", "查得太频繁，稍后自动重试"], ["login", "账号登录有问题"],
  ["service", "官方接口出错"], ["unreadable", "返回的内容看不懂"], ["other", "原因不明"],
] as const)("shows a safe first failure for %s", (reason, label) => {
  const html = renderToStaticMarkup(view({ ...sample(), queriedAt: null, success: false, credentialStatus: "not_found",
    error: "private detail", tiers: [], refreshFailure: { reason, atMs: now } }));
  expect(html).toContain("还没查到额度 · " + label);
  expect(html).not.toContain("private detail");
  expect(html).toContain("<button");
});

it("applies reset and stale rules to Copilot and Kiro", () => {
  mocks.quota = sample();
  const copilot = renderToStaticMarkup(<CopilotQuotaFooter inline />);
  expect(copilot).not.toMatch(/100%|text-green/);
  expect(copilot).toContain("31%");
  mocks.quota.tiers = [{ name: "kiro_agentic_requests", used: 9, limit: 10, utilization: 90, resetsAt: new Date(now).toISOString() }];
  const kiro = renderToStaticMarkup(<KiroOauthQuotaFooter inline />);
  expect(kiro).not.toMatch(/90%|9\/10/);
  expect(kiro).toContain("已重置，等待更新");
});

it("honors configured intervals, known durations, explicit resets and unknown windows", async () => {
  const { quotaFreshness } = await import("@/utils/providerQuotaUi");
  const status = (age: number, name: string, reset?: number) =>
    quotaFreshness(now, now - age * hour, 2 * hour, false, name, reset);
  expect(status(4, "weekly")).toBe("current");
  expect(status(4.1, "weekly")).toBe("stale");
  expect(status(6, "five_hour", now + 1000)).toBe("stale");
  expect(status(1, "weekly", now)).toBe("reset");
  for (const [name, length] of [["daily", 24], ["seven_day_opus", 168], ["30_day", 720]] as const) {
    expect(status(length + 1, name)).toBe("reset");
  }
  expect(status(800, "unknown")).toBe("stale");
});
