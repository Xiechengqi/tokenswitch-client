import { describe, expect, it } from "vitest";

import {
  formatBankedResetSummary,
  formatQuotaSummary,
  formatSubscriptionExpirySummary,
} from "./SubscriptionQuotaFooter";
import type { SubscriptionQuota } from "@/types/subscription";

describe("SubscriptionQuotaFooter summaries", () => {
  it("uses the same countdown as Banked Reset for held Claude grants, regardless of readiness", () => {
    const now = Date.parse("2026-12-24T12:00:00Z");
    const quota: SubscriptionQuota = {
      tool: "claude_oauth", success: true, credentialStatus: "valid", credentialMessage: "Claude Pro",
      tiers: [], extraUsage: null, error: null, queriedAt: now,
      claudeLimitResets: {
        fetchedAtMs: now, stale: false, eligible: true, atLimit: false, remainingCount: 1, redeemableCount: 0,
        grants: [{ kind: "full", state: "needsLimit", resetsLeft: 1, expiresAtMs: Date.parse("2026-12-25T07:59:00Z"),
          clears: ["five_hour", "seven_day"], useRequiresLimit: true, percentUsed: {} }],
      },
    };
    expect(formatQuotaSummary(quota, [], undefined, now)).toBe("Claude Pro · Limit Reset 1 · expires 19h59m");
    expect(formatQuotaSummary(quota, [], undefined, now + 300000)).toContain("cached");
    expect(formatQuotaSummary(quota, [], undefined, Date.parse("2026-12-25T07:59:00Z"))).toBe("Claude Pro");
    expect(formatQuotaSummary({ ...quota, tool: "codex_oauth" }, [], undefined, now)).toBe("Claude Pro");
    const grants = quota.claudeLimitResets!.grants;
    grants[0].state = "blocked";
    grants.push({ ...grants[0], state: "ready", resetsLeft: 2 }, { ...grants[0], state: "paused" },
      { ...grants[0], state: "scheduled", startsAtMs: now + 1000 },
      { ...grants[0], expiresAtMs: now + 5400000 }, { ...grants[0], expiresAtMs: now });
    expect(formatQuotaSummary(quota, [], undefined, now)).toBe("Claude Pro · Limit Reset 4 · expires 1h30m / 19h59m");
    expect(formatQuotaSummary(quota, [], undefined, now + 5400000)).toBe("Claude Pro · Limit Reset 3 · expires 18h29m · cached");
  });

  it("keeps Codex subscription probe failures actionable", () => {
    expect(
      formatSubscriptionExpirySummary({
        expiryCapability: "automatic",
        expiryAvailability: "anti_bot_challenge",
      }),
    ).toBe("subscription probe blocked by an upstream challenge");
    expect(
      formatSubscriptionExpirySummary({
        expiryCapability: "automatic",
        expiryAvailability: "unauthorized",
      }),
    ).toBe("reconnect the OpenAI account");
    expect(
      formatSubscriptionExpirySummary({
        expiryCapability: "automatic",
        expiryAvailability: "rate_limited",
      }),
    ).toBe("subscription probe rate limited");
  });

  it("shows a read-only Banked Reset count and distinct expiries", () => {
    const now = Date.parse("2026-08-24T00:00:00Z");
    const summary = formatBankedResetSummary(
      {
        availableCount: 2,
        detailsAvailable: true,
        detailsStale: false,
        nextExpiresAt: "2026-08-25T01:00:00Z",
        credits: [
          { status: "available", expiresAt: "2026-08-25T01:00:00Z" },
          { status: "available", expiresAt: "2026-08-26T01:00:00Z" },
        ],
      },
      undefined,
      now,
    );

    expect(summary).toBe("Banked Reset 2 · expires 1d1h / 2d1h");
  });

  it("marks count-only Banked Reset snapshots as lacking details", () => {
    expect(
      formatBankedResetSummary({
        availableCount: 3,
        detailsAvailable: false,
        detailsStale: false,
        credits: [],
      }),
    ).toBe("Banked Reset 3 · details unavailable");
  });

  it("keeps Grok weekly and monthly period resets in the shared footer summary", () => {
    const now = Date.parse("2026-08-24T00:00:00Z");
    const quota: SubscriptionQuota = {
      tool: "grok_oauth",
      credentialStatus: "valid",
      credentialMessage: "SuperGrok",
      success: true,
      tiers: [
        {
          name: "grok_weekly",
          utilization: 25,
          resetsAt: "2026-08-24T02:00:00Z",
        },
        {
          name: "grok_monthly",
          utilization: 50,
          resetsAt: "2026-08-27T00:00:00Z",
        },
      ],
      extraUsage: null,
      error: null,
      queriedAt: now,
    };

    const summary = formatQuotaSummary(quota, quota.tiers, undefined, now);

    expect(summary).toContain("Weekly 25% 2h0m");
    expect(summary).toContain("Monthly 50% 3d0h");
    expect(quota.bankedReset).toBeUndefined();
  });

  it("shows the Devin plan countdown in days and hours beside both quota windows", () => {
    const now = Date.parse("2026-12-08T01:00:00Z");
    const quota: SubscriptionQuota = {
      tool: "devin_oauth",
      credentialStatus: "valid",
      credentialMessage: "Pro",
      subscription: {
        periodStartAt: "2026-11-20T05:00:00Z",
        periodEndAt: "2026-12-20T05:00:00Z",
      },
      success: true,
      tiers: [
        { name: "daily", used: 0, limit: 100, unit: "percent", utilization: 0, resetsAt: "2026-12-08T05:50:00Z" },
        { name: "weekly", used: 0, limit: 100, unit: "percent", utilization: 0, resetsAt: "2026-12-13T05:00:00Z" },
      ],
      extraUsage: null,
      error: null,
      queriedAt: now,
    };

    expect(formatQuotaSummary(quota, quota.tiers, undefined, now)).toBe(
      "Pro · expire in 12d4h · daily 0/100 percent 0% 4h50m · weekly 0/100 percent 0% 5d4h",
    );
    expect(formatQuotaSummary(quota, [], undefined, Date.parse("2026-12-19T05:00:00Z")))
      .toBe("Pro · expire in 1d0h");
    expect(formatQuotaSummary(quota, [], undefined, Date.parse("2026-12-20T00:00:00Z")))
      .toBe("Pro · expire in 0d5h");
    expect(formatQuotaSummary(quota, [], undefined, Date.parse("2026-12-20T05:00:00Z")))
      .toBe("Pro");
    expect(formatQuotaSummary({ ...quota, subscription: null }, [], undefined, now)).toBe("Pro");
  });

  it("includes the Claude Fable model-family pool beside the shared windows", () => {
    const now = Date.parse("2026-09-03T00:00:00Z");
    const quota: SubscriptionQuota = {
      tool: "claude_oauth",
      credentialStatus: "valid",
      credentialMessage: "Claude Max 20x",
      success: true,
      tiers: [
        {
          name: "five_hour",
          utilization: 3,
          resetsAt: "2026-09-03T04:22:00Z",
        },
        {
          name: "seven_day",
          utilization: 24,
          resetsAt: "2026-09-08T09:00:00Z",
        },
        {
          name: "seven_day_fable",
          utilization: 41,
          resetsAt: "2026-09-08T09:00:00Z",
          scope: "model_family",
          capacityPool: "claude_fable_7d_oi",
          modelFamily: "claude-fable-5",
          relativeWeeklyCapacity: 0.5,
          source: "anthropic_ratelimit_7d_oi",
        },
      ],
      unobservedTiers: [
        {
          name: "seven_day_fable",
          label: "Fable 7d",
          scope: "model_family",
          capacityPool: "claude_fable_7d_oi",
          modelFamily: "claude-fable-5",
          relativeWeeklyCapacity: 0.5,
          source: "claude_subscription_plan",
          reason: "awaiting_upstream_observation",
        },
      ],
      extraUsage: null,
      error: null,
      queriedAt: now,
    };

    const summary = formatQuotaSummary(quota, quota.tiers, undefined, now);

    expect(summary).toContain("5h 3% 4h22m");
    expect(summary).toContain("7d 24% 5d9h");
    expect(summary).toContain("Fable 7d 41% 5d9h");
    expect(summary).not.toContain("awaiting observation");
  });

  it("shows an unobserved Fable pool without inventing zero percent usage", () => {
    const quota: SubscriptionQuota = {
      tool: "claude_oauth",
      credentialStatus: "valid",
      credentialMessage: "Claude Max 20x",
      success: true,
      tiers: [
        {
          name: "seven_day",
          utilization: 24,
          resetsAt: null,
        },
      ],
      unobservedTiers: [
        {
          name: "seven_day_fable",
          label: "Fable 7d",
          scope: "model_family",
          capacityPool: "claude_fable_7d_oi",
          modelFamily: "claude-fable-5",
          relativeWeeklyCapacity: 0.5,
          source: "claude_subscription_plan",
          reason: "awaiting_upstream_observation",
        },
      ],
      extraUsage: null,
      error: null,
      queriedAt: null,
    };

    const summary = formatQuotaSummary(quota, quota.tiers);

    expect(summary).toContain("Fable 7d awaiting observation");
    expect(summary).not.toContain("Fable 7d 0%");
  });

  it("localizes the unobserved Fable state", () => {
    const quota: SubscriptionQuota = {
      tool: "claude_oauth",
      credentialStatus: "valid",
      credentialMessage: "Claude Max 5x",
      success: true,
      tiers: [],
      unobservedTiers: [
        {
          name: "seven_day_fable",
          label: "Fable 7d",
          scope: "model_family",
          capacityPool: "claude_fable_7d_oi",
          source: "claude_subscription_plan",
          reason: "awaiting_upstream_observation",
        },
      ],
      extraUsage: null,
      error: null,
      queriedAt: null,
    };
    const t = (key: string) =>
      key === "subscription.awaitingObservation" ? "待观测" : key;

    expect(formatQuotaSummary(quota, [], t)).toContain("Fable 7d 待观测");
  });
});
