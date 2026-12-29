import { describe, expect, it } from "vitest";
import {
  formatShareLimitInput,
  formatShareTokens,
  getShareDisplayStatus,
  getProviderCardShareDisplayStatus,
  shareLimitStatus,
  PERMANENT_EXPIRES_AT,
  isUnlimitedParallelLimit,
  isUnlimitedTokenLimit,
  normalizeShareLimitValue,
  UNLIMITED_LIMIT_SENTINEL,
  UNLIMITED_TOKEN_LIMIT,
} from "./shareUtils";
import { normalizeShareRecord } from "./shareRecordNormalize";

describe("shareUtils limits", () => {
  it("treats MAX_SAFE_INTEGER as unlimited", () => {
    expect(normalizeShareLimitValue(UNLIMITED_LIMIT_SENTINEL)).toBe(
      UNLIMITED_TOKEN_LIMIT,
    );
    expect(isUnlimitedTokenLimit(UNLIMITED_LIMIT_SENTINEL)).toBe(true);
    expect(isUnlimitedParallelLimit(UNLIMITED_LIMIT_SENTINEL)).toBe(true);
    expect(formatShareLimitInput(UNLIMITED_LIMIT_SENTINEL)).toBe("");
  });

  it("keeps finite limits unchanged", () => {
    expect(normalizeShareLimitValue(100_000)).toBe(100_000);
    expect(formatShareLimitInput(100_000)).toBe("100000");
  });

  it("normalizes share records with legacy unlimited sentinel", () => {
    const share = normalizeShareRecord({
      id: "share-1",
      tokenLimit: UNLIMITED_LIMIT_SENTINEL,
      parallelLimit: UNLIMITED_LIMIT_SENTINEL,
      bindings: { claude: "provider-1" },
    });

    expect(share?.tokenLimit).toBe(UNLIMITED_TOKEN_LIMIT);
    expect(share?.parallelLimit).toBe(UNLIMITED_TOKEN_LIMIT);
  });

  it("reads canonical freeAccess without legacy sale projection", () => {
    const share = normalizeShareRecord({
      id: "share-private",
      bindings: { codex: "provider-1" },
      freeAccess: false,
    });

    expect(share?.freeAccess).toBe(false);
  });
});

describe("getShareDisplayStatus", () => {
  it("falls back to sharing when tunnel probe is missing but share is running", () => {
    expect(
      getShareDisplayStatus(
        {
          status: "active",
          tunnelUrl: "https://share-abc.example.com",
        },
        true,
        null,
      ),
    ).toBe("sharing");
  });
});

describe("account quota roundtrip", () => {
  const cycle = { streamIncarnation: "stream", sourceRef: "opaque", sourceEpoch: 1, bucketId: "weekly",
    cycleId: "cycle", cycleSequence: 2, cycleRevision: 3, startsAtMs: 4123, endsAtMs: null,
    basis: "publicAnnouncement", observedAtMs: 5000, eventId: "public:event" };
  function record(accountQuotaCycle: unknown = cycle) {
    return { id: "share-account", bindings: { codex: "provider" }, userGrants: { "u@example.com": {
      email: "u@example.com", active: true, role: "shareto", policy: { tokenPeriod: "accountReset", tokenLimit: 100 },
      accountQuotaCycle, accountResetCapability: { support: "supported", syncStatus: "stale", minimumContractVersion: 8 },
      accountUsageBaseline: { sourceRef: "opaque", cycleId: "cycle", targetTokens: 10, usageWatermark: 5, appliedAtMs: 4500 },
      usageQuota: { period: "accountReset", windowStartsAtMs: 4123, effectiveTokensUsed: 20, observedTokensUsed: 30,
        manualOffsetTokens: -10, observedRequestsCount: 2, rebaseApplies: true, usageWatermark: 7 },
    } } };
  }
  it("keeps millisecond/open boundaries, baseline and exact watermark across export/import", () => {
    const normalized = normalizeShareRecord(JSON.parse(JSON.stringify(record())));
    const grant = normalized?.userGrants?.["u@example.com"];
    expect(grant?.policy.tokenPeriod).toBe("accountReset");
    expect(grant?.accountQuotaCycle).toEqual(cycle);
    expect(grant?.accountUsageBaseline?.usageWatermark).toBe(5);
    expect(grant?.usageQuota?.usageWatermark).toBe(7);
    expect(grant?.accountResetCapability?.syncStatus).toBe("stale");
  });
  it.each([{ ...cycle, sourceEpoch: 0 }, { ...cycle, cycleRevision: 0 }, { ...cycle, startsAtMs: 4123.5 },
    { ...cycle, endsAtMs: 4123 }, { ...cycle, observedAtMs: 4000 }, { ...cycle, basis: "expiry" }])(
    "does not normalize malformed boundaries into usable quota: %j", (invalid) => {
      expect(normalizeShareRecord(record(invalid))?.userGrants?.["u@example.com"].accountQuotaCycle).toBeUndefined();
    });
});

describe("formatShareTokens", () => {
  it("chooses the unit after rounding", () => {
    expect(formatShareTokens(999_950, "en")).toBe("1.00M");
    expect(formatShareTokens(999_999_999, "en")).toBe("1.00B");
    expect(formatShareTokens(99_999_500, "zh")).toBe("1.00 亿");
    expect(formatShareTokens(99_995_000, "zh")).toBe("9999.5 万");
    expect(formatShareTokens(46_052_134, "zh-CN")).toBe("4605.2 万");
  });

  it("uses the UI language's units and grouping", () => {
    expect(formatShareTokens(150_000_000, "ja")).toBe("1.50 億");
    expect(formatShareTokens(150_000_000, "zh-TW")).toBe("1.50 億");
    expect(formatShareTokens(12_000, "zh-TW")).toBe("1.2 萬");
    expect(formatShareTokens(1_500, "en")).toBe("1.5K");
    expect(formatShareTokens(9_999, "zh")).toBe((9_999).toLocaleString("zh"));
    expect(formatShareTokens(0, "en")).toBe("0");
    expect(formatShareTokens(null, "en")).toBe("0");
  });
});

describe("share limit status", () => {
  const now = Date.UTC(2026, 11, 29);
  const share = { status: "active", tokenLimit: 100, tokensUsed: 90 };
  const expires = (delta: number) => new Date(now + delta).toISOString();

  it("detects both stops independently before the next request and preserves stored reasons", () => {
    expect(shareLimitStatus({ ...share, tokensUsed: 100 }, now).stopped).toBe("exhausted");
    expect(shareLimitStatus({ ...share, expiresAt: expires(-1) }, now).stopped).toBe("expired");
    expect(shareLimitStatus({ ...share, tokensUsed: 101, expiresAt: expires(-1) }, now)).toMatchObject({
      exhausted: true, expired: true, remainingPercent: undefined, remainingSeconds: undefined,
    });
    for (const status of ["exhausted", "expired"]) {
      expect(shareLimitStatus({ status }, now).stopped).toBe(status);
    }
  });

  it("warns from ninety percent and three days inclusive only while active", () => {
    const threeDays = 3 * 86400000;
    expect(shareLimitStatus({ ...share, expiresAt: expires(threeDays) }, now)).toMatchObject({
      remainingPercent: 10, remainingSeconds: 259200,
    });
    for (const input of [
      { ...share, tokensUsed: 89, expiresAt: expires(threeDays + 1) },
      { ...share, tokenLimit: -1, expiresAt: PERMANENT_EXPIRES_AT },
      { ...share, status: "paused", expiresAt: expires(1000) },
    ]) {
      expect(shareLimitStatus(input, now)).toMatchObject({
        stopped: undefined, remainingPercent: undefined, remainingSeconds: undefined,
      });
    }
    expect(shareLimitStatus({ ...share, tokenLimit: 1000, tokensUsed: 999 }, now).remainingPercent).toBe(0);
  });

  it("keeps second, millisecond and ISO expiries consistent across tags, list and connection", async () => {
    const { canConnect } = await import("@/lib/shareConnection");
    for (const expiresAt of [1700000000, 1700000000000, "2023-11-14T22:13:20Z"]) {
      const record = normalizeShareRecord({ ...share, id: "past", subdomain: "past", expiresAt, bindings: { codex: "test" } })!;
      expect(Date.parse(record.expiresAt!)).toBe(1700000000000);
      expect(getProviderCardShareDisplayStatus(record)).toBe("expired");
      expect(getShareDisplayStatus(record, true)).toBe("expired");
      expect(canConnect(record)).toBe(false);
    }
  });

  it("uses matching plain language keys in all four locales", async () => {
    const locales = await Promise.all([
      import("../i18n/server-locales/en.json"), import("../i18n/server-locales/ja.json"),
      import("../i18n/server-locales/zh.json"), import("../i18n/server-locales/zh-TW.json"),
    ]);
    for (const { default: { shareLimits } } of locales) {
      expect(Object.keys(shareLimits).sort()).toEqual(Object.keys(locales[0].default.shareLimits).sort());
      expect(Object.values(shareLimits).join("")).not.toMatch(/provider|反代|。\s/i);
    }
  });
});
