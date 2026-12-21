import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { SubscriptionQuota } from "@/types/subscription";
import CodeBuddyOauthQuotaFooter from "./CodeBuddyOauthQuotaFooter";

const mocks = vi.hoisted(() => ({ quota: undefined as SubscriptionQuota | undefined, refetch: vi.fn(), refresh: vi.fn() }));
vi.mock("@/lib/query/subscription", () => ({
  useCodeBuddyOauthQuota: () => ({ data: mocks.quota, isFetching: false, refetch: mocks.refetch }),
  useSubscriptionQuota: vi.fn(),
}));
vi.mock("@/lib/api/subscription", () => ({ subscriptionApi: { refreshOauthQuota: mocks.refresh } }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

beforeEach(async () => {
  vi.spyOn(Date, "now").mockReturnValue(Date.parse("2026-11-04T00:00:00Z"));
  await i18n.changeLanguage("en");
  mocks.refresh.mockReset().mockResolvedValue({});
  mocks.refetch.mockReset().mockResolvedValue({});
  mocks.quota = {
    tool: "workbuddy_oauth", credentialStatus: "valid", credentialMessage: "Buddy",
    success: true, tiers: [{ name: "codebuddy_package_2", label: "CodeBuddy个人体验版",
      utilization: 0.1, used: 0.5, limit: 500, unit: "credits", resetsAt: "2026-11-24T12:00:00Z",
      expiresAt: "2026-11-24T12:00:00Z" }], extraUsage: null, error: null,
    queriedAt: 1793706177823,
    providerUsage: { status: "complete", scope: "account", source: "buddy_official_request_usage", timezone: "Asia/Shanghai",
      collectedAt: Date.now() - 1000, rangeStart: "2026-10-05", rangeEnd: "2026-11-04", requestCount: 132,
      usageToday: 0.45, usage7Days: 0.45, usageThisMonth: 0.45, usageTotal: 0.45 },
  };
});

afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); });

async function render(product: "workbuddy_oauth" | "codebuddy_oauth", inline = true) {
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => { root.render(<CodeBuddyOauthQuotaFooter inline={inline} meta={{ providerType: product,
    authBinding: { source: "managed_account", authProvider: product, accountId: "fixture-account", authIdentityGeneration: 1 } }} />); });
  return { container, close: async () => { await act(async () => root.unmount()); container.remove(); } };
}

describe.each(["workbuddy_oauth", "codebuddy_oauth"] as const)("%s quota", (product) => {
  it("hides the previous day at Shanghai midnight and refreshes the cached view", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-11-04T15:59:59Z"));
    const view = await render(product);
    try {
      expect(view.container.textContent).toContain("today 0.45");
      await act(async () => { await vi.advanceTimersByTimeAsync(1100); });
      expect(view.container.textContent).not.toContain("today 0.45");
      expect(mocks.refetch).toHaveBeenCalledTimes(1);
    } finally { await view.close(); }
  });

  it.each([true, false])("shows one expiry and official usage in the same summary (inline=%s)", async (inline) => {
    const view = await render(product, inline);
    try {
      const text = view.container.textContent!;
      const usage = product === "workbuddy_oauth" ? "Used" : "Base credits";
      expect(text).toContain(`${usage} 0.5/500 credits · Next expiry 20d12h · Official usage (account): today 0.45 · this month 0.45 credits`);
      expect(view.container.querySelector("button")?.parentElement?.textContent).toContain("Official usage (account)");
      expect(text.match(/0\.5\/500 credits/g)).toHaveLength(1);
      expect(text).not.toMatch(/Resource packages:|%|cycle ends|expires|7 days|requests|collected|2026-|UTC|including other shares/);
    } finally { await view.close(); }
  });

  it.each([true, false])("merges check-in batches without changing refresh or official usage (inline=%s)", async (inline) => {
    await i18n.changeLanguage("zh");
    const original = mocks.quota!.tiers[0];
    mocks.quota!.tiers = [
      { ...original, label: "CodeBuddy个人版拉新权益包", used: 291.97, limit: 1500, expiresAt: "2026-12-02T04:00:00Z" },
      { ...original, name: "codebuddy_package_3", label: "CodeBuddy个人版国内运营裂变包", used: 0, limit: 100, expiresAt: "2026-12-02T23:00:00Z" },
      { ...original, name: "codebuddy_package_4", label: "CodeBuddy个人版国内运营裂变包", used: 0, limit: 100, expiresAt: "2026-12-03T23:00:00Z" },
      { ...original, used: 500, limit: 500, expiresAt: "2026-11-28T13:00:00Z" },
    ];
    const view = await render(product, inline);
    try {
      const help = view.container.querySelector("span[title]")!.getAttribute("title")!;
      if (product === "workbuddy_oauth") {
        expect(view.container.textContent).toBe("已用 291.97/1700 credits · 最近到期 28d4h · 官方用量（账号）：今日 0.45 · 本月 0.45 credits");
        expect(help).toContain("剩余 1408.03 credits");
        expect(help.match(/最近到期/g)).toHaveLength(1);
        expect(help).toContain(new Date("2026-12-02T04:00:00Z").toLocaleString());
        expect(help).not.toMatch(/CodeBuddy|500\/500|周期重置|100 credits/);
        return;
      }
      expect(view.container.textContent).toContain("注册积分奖励 291.97/1500 credits · 签到 0/200 credits · 基础积分 500/500 credits · 最近到期 28d4h · 官方用量（账号）：今日 0.45 · 本月 0.45 credits");
      expect(help).toContain("已用 / 总额");
      expect(help.match(/CodeBuddy个人版国内运营裂变包/g)).toHaveLength(2);
      expect(help).toContain("剩余 1208.03 credits");
      expect(help).toContain("周期重置：");
    } finally { await view.close(); }
  });

  it("removes an expired batch on the existing display clock without fetching or mutating quota", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const snapshotTime = Date.now();
    mocks.quota!.tiers[0].expiresAt = new Date(snapshotTime + 20_000).toISOString();
    const before = JSON.stringify(mocks.quota);
    const view = await render(product);
    try {
      expect(view.container.textContent).toContain("Next expiry 1m");
      vi.mocked(Date.now).mockReturnValue(snapshotTime + 30_000);
      await act(async () => { vi.advanceTimersByTime(30_000); });
      expect(view.container.textContent).toContain("Expiry status awaiting refresh");
      expect(view.container.textContent).not.toContain("0.5/500 credits");
      expect(view.container.textContent).toContain("today 0.45");
      expect(mocks.refresh).not.toHaveBeenCalled();
      expect(JSON.stringify(mocks.quota)).toBe(before);
    } finally { await view.close(); }
  });

  it.each([["stalled", "Official usage scan stalled"], ["partial", "Official usage is incomplete"]] as const)(
    "keeps package information and hides partial totals for %s scans", async (status, label) => {
      mocks.quota!.providerUsage = { ...mocks.quota!.providerUsage, status };
      const view = await render(product);
      try {
        expect(view.container.textContent).toContain("0.5/500 credits");
        expect(view.container.textContent).toContain(label);
        expect(view.container.textContent).not.toContain("today 0.45");
      } finally { await view.close(); }
    },
  );

  it("keeps missing usage unknown and still displays a valid package snapshot", async () => {
    mocks.quota!.providerUsage = { status: "complete", usageToday: 0.45 };
    const view = await render(product);
    try {
      expect(view.container.textContent).toContain("0.5/500 credits");
      expect(view.container.textContent).toContain("Official usage is temporarily unavailable");
      expect(view.container.textContent).not.toContain("today 0.00");
      expect(view.container.textContent).not.toContain("collected");
    } finally { await view.close(); }
  });

  it("manual refresh keeps the bound product and forces both upstream snapshots", async () => {
    const view = await render(product);
    try {
      await act(async () => view.container.querySelector("button")!.click());
      expect(mocks.refresh).toHaveBeenCalledWith(product, "fixture-account", product, undefined, undefined, true, 1);
      expect(mocks.refetch).toHaveBeenCalled();
    } finally { await view.close(); }
  });

  it("keeps the official ledger visible when resource package refresh failed", async () => {
    mocks.quota!.success = false;
    mocks.quota!.error = "Package refresh unavailable";
    const view = await render(product);
    try {
      expect(view.container.textContent).toContain("today 0.45");
      expect(view.container.textContent).not.toContain("0.5/500 credits");
    } finally { await view.close(); }
  });

  it("labels the core accounting values in Chinese", async () => {
    await i18n.changeLanguage("zh");
    mocks.quota!.tiers[0].resetsAt = null;
    mocks.quota!.tiers[0].expiresAt = "2026-11-24T12:00:00Z";
    const view = await render(product);
    try {
      const label = product === "workbuddy_oauth" ? "已用" : "基础积分";
      expect(view.container.textContent).toContain(`${label} 0.5/500 credits · 最近到期 20d12h · 官方用量（账号）：今日 0.45 · 本月 0.45 credits`);
      expect(view.container.textContent).not.toMatch(/资源包：|采集|请求数|7 日|周期结束|2026-|132 次/);
    } finally { await view.close(); }
  });
});

it("uses only the available WorkBuddy grants for a partial snapshot with unfamiliar names", async () => {
  mocks.quota!.quotaStatus = "partial";
  mocks.quota!.tiers[0].name = "other_grant";
  const view = await render("workbuddy_oauth");
  try {
    expect(view.container.textContent).toBe("Used 0.5/500 credits (partial data) · Next known expiry 20d12h · Official usage (account): today 0.45 · this month 0.45 credits");
  } finally { await view.close(); }
});

it.each([
  ["Package refresh unavailable", "Package refresh unavailable"],
  ["CodeBuddy个人体验版", "Credit balance unavailable"],
])("keeps a failed WorkBuddy snapshot from using the first package or billing cycle (%s)", async (error, message) => {
  mocks.quota!.success = false;
  mocks.quota!.error = error;
  mocks.quota!.subscription = { planLabel: "Spent", expiresAt: "2026-11-05T00:00:00Z" };
  const view = await render("workbuddy_oauth");
  try {
    expect(view.container.textContent).toContain(message);
    expect(view.container.textContent).toContain("today 0.45");
    expect(view.container.textContent).not.toMatch(/Spent|CodeBuddy|expiry|expire|1d/);
  } finally { await view.close(); }
});

it("moves to the next WorkBuddy grant as the first one expires, without fetching", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  const start = Date.now();
  const original = mocks.quota!.tiers[0];
  const first = new Date(start + 30_000).toISOString();
  mocks.quota!.tiers = [
    original,
    { ...original, name: "codebuddy_package_3", used: 0, limit: 100, expiresAt: first },
  ];
  const view = await render("workbuddy_oauth");
  try {
    const summary = view.container.querySelector("span[title]")!;
    expect(summary.textContent).toContain("Used 0.5/600 credits · Next expiry 1m");
    expect(summary.getAttribute("title")).toContain(new Date(first).toLocaleString());
    vi.mocked(Date.now).mockReturnValue(start + 30_000);
    await act(async () => { vi.advanceTimersByTime(30_000); });
    expect(summary.textContent).toContain("Used 0.5/500 credits · Next expiry 20d11h · Official usage");
    expect(summary.getAttribute("title")).toContain(new Date(original.expiresAt!).toLocaleString());
    expect(summary.getAttribute("title")).not.toContain(new Date(first).toLocaleString());
    expect(mocks.refresh).not.toHaveBeenCalled();
  } finally { await view.close(); }
});

it("keeps official usage and refresh when WorkBuddy has only spent credits", async () => {
  mocks.quota!.tiers[0].used = 500;
  const view = await render("workbuddy_oauth");
  try {
    expect(view.container.textContent).toBe("No credits available · Official usage (account): today 0.45 · this month 0.45 credits");
    expect(view.container.querySelector("span[title]")?.getAttribute("title")).toBe("No credits available");
    expect(view.container.querySelector("button")?.disabled).toBe(false);
  } finally { await view.close(); }
});

it("shows the Beijing monthly boundary without treating the grant as expired or refreshing it", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-12-31T15:59:59Z"));
  await i18n.changeLanguage("zh");
  mocks.quota!.providerUsage = undefined;
  const tier = mocks.quota!.tiers[0];
  Object.assign(tier, {
    label: "Free Plan Subscription", used: 1.44, limit: 100,
    expiresAt: "2035-02-04T09:36:55Z", resetsAt: "2026-12-31T15:59:59Z",
    buddyCreditBoundary: { kind: "reset", at: "2026-12-31T16:00:00Z" },
  });
  const view = await render("codebuddy_oauth");
  try {
    expect(view.container.textContent).toContain("下次重置 1m");
    expect(view.container.querySelector("span[title]")!.getAttribute("title")).toMatch(
      /本期截至 2026-12-31 23:59:59.*下次重置 2027-01-01 00:00:00.*权益到期 2035-02-04 17:36:55.*北京时间/);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(view.container.textContent).toContain("本期已结束，等待额度刷新");
    expect(view.container.textContent).not.toContain("最近到期");
    const previous = view.container.querySelector("span[title]")!.getAttribute("title");
    expect(previous).toMatch(/上次采集.*原定重置 2027-01-01 00:00:00/);
    expect(previous).not.toContain("下次重置");
    expect(tier.used).toBe(1.44);
    expect(mocks.refetch).not.toHaveBeenCalled();
  } finally { await view.close(); }
});

it("keeps estimates explicit and prioritizes an earlier bonus deadline", async () => {
  vi.mocked(Date.now).mockReturnValue(Date.parse("2026-12-21T02:32:43Z"));
  const tier = mocks.quota!.tiers[0];
  tier.label = "Free Plan Subscription";
  tier.resetsAt = null;
  tier.expiresAt = "2035-02-04T09:36:55Z";
  tier.buddyCreditBoundary = { kind: "estimated_reset", at: "2026-12-31T16:00:00Z" };
  const view = await render("codebuddy_oauth");
  try {
    expect(view.container.textContent).toContain("Estimated reset 10d13h");
  } finally { await view.close(); }
  mocks.quota!.tiers.push({ name: "codebuddy_package_1", label: "Bonus Pack", limit: 250, used: 0, utilization: 0,
    unit: "credits", resetsAt: null, expiresAt: "2026-12-22T02:32:43Z" });
  const mixed = await render("codebuddy_oauth");
  try {
    expect(mixed.container.textContent).toContain("Next expiry 1d0h");
    expect(mixed.container.textContent).not.toContain("Estimated reset");
  } finally { await mixed.close(); }
});

it("shows site-day totals and switches the model ranking without refetching", async () => {
  const quota = mocks.quota!;
  quota.buddyPlan = { name: "Plan A", paid: true, partial: false };
  Object.assign(quota.providerUsage!, {
    days: [{ date: "2026-11-04", credit: 0.45, requestCount: 1 }, { date: "2026-10-19", credit: 7, requestCount: 2 }],
    models: [{ model: "recent", usage7Days: 0.45, usage30Days: 0.45 }, { model: "older", usage7Days: 0, usage30Days: 7 }],
  });
  const view = await render("codebuddy_oauth");
  try {
    const details = view.container.querySelector("details")!;
    expect(details.textContent).toContain("Plan A");
    expect(details.querySelectorAll("progress")).toHaveLength(7);
    expect(details.textContent).toContain("recent");
    expect(details.textContent).not.toContain("older");
    await act(async () => details.querySelectorAll("button")[1].click());
    expect(details.querySelectorAll("progress")).toHaveLength(30);
    expect(details.textContent).toContain("7.45 credits");
    expect(details.textContent!.indexOf("older")).toBeLessThan(details.textContent!.indexOf("recent"));
    expect(mocks.refresh).not.toHaveBeenCalled();
  } finally { await view.close(); }
});
