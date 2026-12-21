import { describe, expect, it } from "vitest";
import i18n from "@/i18n";
import type { QuotaTier } from "@/types/subscription";
import { buildBuddyQuotaSummary, buildWorkBuddyQuotaSummary } from "./buddyQuotaSummary";

const now = Date.parse("2026-11-06T00:00:00Z");
const deadline = (days: number, hours = 0) => new Date(now + (days * 24 + hours) * 3_600_000).toISOString();
const t = i18n.getFixedT("zh");
const tier = (label: string, used = 0, limit = 100, expiresAt: string | null = deadline(29)): QuotaTier => ({
  name: "codebuddy_package_1", label, used, limit, expiresAt, resetsAt: null, utilization: used / limit * 100, unit: "credits",
});
const checkin = "CodeBuddy个人版国内运营裂变包";

describe("WorkBuddy account credits", () => {
  it("merges live credit grants across plans in any order before rounding, without changing the snapshot", () => {
    const tiers = [
      tier("Bonus Pack", 5.123, 80, deadline(3)),
      tier("Spent", 50, 50, deadline(0, 1)),
      tier("Expired", 1, 180, deadline(0)),
      { ...tier("Free Plan Subscription", 7.123, 120, deadline(1)), unit: " Credit ", resetsAt: deadline(0, 2) },
      tier("Bonus Pack", 0, 80, deadline(3)),
    ];
    const before = structuredClone(tiers);
    const result = buildWorkBuddyQuotaSummary(tiers, t, now);
    expect(result.text).toBe("已用 12.25/280 credits · 最近到期 1d0h");
    expect(result.details).toBe(`已用 12.25/280 credits\n剩余 267.75 credits\n最近到期 ${new Date(deadline(1)).toLocaleString()}`);
    expect(buildWorkBuddyQuotaSummary([...tiers].reverse(), t, now)).toEqual(result);
    expect(tiers).toEqual(before);
  });

  it("excludes exhausted batches before assessing the next known expiry", () => {
    const known = tier("Plan", 3, 100, deadline(4));
    const noDate = { ...tier("Bonus", 0, 10, null), resetsAt: deadline(1) };
    expect(buildWorkBuddyQuotaSummary([tier("Spent", 100, 100, null), known], t, now).text)
      .toBe("已用 3/100 credits · 最近到期 4d0h");
    expect(buildWorkBuddyQuotaSummary([noDate, known], t, now).text)
      .toBe("已用 3/110 credits · 最近已知到期 4d0h");
    expect(buildWorkBuddyQuotaSummary([noDate], t, now).text).toBe("已用 0/10 credits · 到期时间未知");
    expect(buildWorkBuddyQuotaSummary([{ ...known, expiresAt: "bad" }], t, now).details)
      .toContain("到期时间未知");
    expect(buildWorkBuddyQuotaSummary([known], t, now, true).text).toContain("最近已知到期");
  });

  it("distinguishes unavailable data from spent credits and skips invalid amounts, units and scopes", () => {
    const valid = tier("Plan", 0, 100, deadline(7));
    const unreliable = [
      { ...tier("USD"), unit: "USD" },
      { ...tier("Other"), scope: "model_family" as const },
      { ...tier("No amount"), used: null },
      tier("NaN", NaN), tier("Negative", -1), tier("Over limit", 101),
    ];
    expect(buildWorkBuddyQuotaSummary([...unreliable, valid], t, now).text)
      .toBe("已用 0/100 credits（部分数据） · 最近已知到期 7d0h");
    for (const tiers of [[], unreliable, [tier("a", 0, Number.MAX_VALUE), tier("b", 0, Number.MAX_VALUE)]]) {
      expect(buildWorkBuddyQuotaSummary(tiers, t, now).text).toBe("积分余额暂不可用");
    }
    expect(buildWorkBuddyQuotaSummary([tier("zero", 0, 0), tier("spent", 100)], t, now).text)
      .toBe("暂无可用积分");
  });

  it("retains a positive balance even when utilization rounds to 100%", () => {
    const grant = { ...tier("Bonus", 99.9999, 100, deadline(1)), utilization: 100 };
    expect(buildWorkBuddyQuotaSummary([grant], t, now).text).toBe("剩余 <0.01 credits · 最近到期 1d0h");
  });
});

describe("CodeBuddy display-only quota summary", () => {
  it("keeps international package labels and balances separate even when a domestic alias matches", () => {
    const result = buildBuddyQuotaSummary([
      tier(checkin, 25, 75), tier(checkin, 0, 75), tier("Expired", 0, 25, deadline(0)),
    ], t, now, true, "intl");
    expect(result.text).toContain(checkin + " 25/75 credits");
    expect(result.text).toContain(checkin + " 0/75 credits");
    expect(result.text).not.toMatch(/签到|150 credits|Expired/);
    expect(result.details).toContain("剩余 50 credits");
    expect(result.details).not.toContain("签到汇总");
  });

  it("summarizes the reported account and excludes the exhausted earliest batch", () => {
    const tiers = [tier("CodeBuddy个人版拉新权益包", 291.97, 1500, deadline(28, 4)),
      tier(checkin, 0, 100, deadline(28, 23)), tier(checkin, 0, 100, deadline(29, 23)),
      tier("CodeBuddy个人体验版", 500, 500, deadline(24, 13))];
    const before = JSON.stringify(tiers);
    const result = buildBuddyQuotaSummary(tiers, t, now);
    expect(result.text).toBe("注册积分奖励 291.97/1500 credits · 签到 0/200 credits · 基础积分 500/500 credits · 最近到期 28d4h");
    expect(result.details).toContain("剩余 1208.03 credits");
    expect(result.details.match(new RegExp(checkin, "g"))).toHaveLength(2);
    expect(JSON.stringify(tiers)).toBe(before);
  });

  it("sums actual partial usage, keeps duplicate batches, and chooses expiry before merging", () => {
    const result = buildBuddyQuotaSummary([tier(checkin, 12.34, 80, deadline(2)), tier(checkin, 1.11, 120, deadline(1)), tier(checkin, 1.11, 120, deadline(1))], t, now);
    expect(result.text).toBe("签到 14.56/320 credits · 最近到期 1d0h");
  });

  it("uses only exact known names with whitespace tolerance and leaves unknown plans separate", () => {
    const result = buildBuddyQuotaSummary([tier("CodeBuddy 个人体验版"), tier("CodeBuddy个人版新裂变包"), tier("Free Plan Subscription"), tier("Free Plan Subscription"), tier("constructor")], t, now);
    expect(result.text).toContain("基础积分");
    expect(result.text).toContain("CodeBuddy个人版新裂变包");
    expect(result.text).toContain("constructor 0/100 credits");
    expect(result.text.match(/Free Plan Subscription/g)).toHaveLength(2);
    expect(buildBuddyQuotaSummary([{ ...tier(checkin), name: "premium" }], t, now).text).toContain(checkin);
  });

  it("never replaces expiry with reset and reports incomplete deadline evidence", () => {
    const unknown = { ...tier(checkin, 0, 100, null), resetsAt: deadline(1) };
    expect(buildBuddyQuotaSummary([unknown], t, now).text).toBe("签到 0/100 credits · 到期时间未知");
    const known = tier(checkin, 0, 100, deadline(10));
    expect(buildBuddyQuotaSummary([unknown, known], t, now).text).toContain("最近已知到期 10d0h");
    expect(buildBuddyQuotaSummary([known], t, now, true).text).toContain("最近已知到期");
    expect(buildBuddyQuotaSummary([{ ...known, resetsAt: deadline(1) }], t, now).text).toContain("最近到期 10d0h");
    expect(buildBuddyQuotaSummary([unknown], t, now).details).toContain("周期重置：");
  });

  it("does not use exhausted balances or invalid dates as expiry candidates", () => {
    expect(buildBuddyQuotaSummary([tier(checkin, 100)], t, now).text).toBe("签到 100/100 credits");
    expect(buildBuddyQuotaSummary([tier(checkin, 0, 100, "bad")], t, now).text).toContain("到期时间未知");
    expect(buildBuddyQuotaSummary([tier(checkin, 100, 100, null)], t, now).text).not.toContain("到期");
  });

  it("excludes expired batches at the exact boundary and marks the snapshot pending refresh", () => {
    const expired = tier(checkin, 20, 100, deadline(0));
    expect(buildBuddyQuotaSummary([expired, tier(checkin)], t, now).text).toBe("签到 0/100 credits · 最近到期 29d0h · 到期状态待刷新");
    expect(buildBuddyQuotaSummary([expired], t, now).text).toBe("到期状态待刷新");
    expect(buildBuddyQuotaSummary([expired], t, now - 1).text).toContain("最近到期 1m");
  });

  it("does not merge unknown units or invalid monetary values, or infer balance from rounded percent", () => {
    const result = buildBuddyQuotaSummary([tier(checkin), { ...tier(checkin), unit: "USD" }, { ...tier(checkin), used: NaN, utilization: 0.01 }], t, now);
    expect(result.text).toContain("签到 0/100 credits · 签到 0/100 USD · 签到 <0.1%");
    expect(result.text).toContain("最近已知到期");
    expect(buildBuddyQuotaSummary([{ ...tier(checkin), used: 99.9999, utilization: 100 }], t, now).text).toContain("最近到期");
  });
});
