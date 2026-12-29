import { describe, expect, it } from "vitest";

import type { ShareUserGrantMap } from "@/lib/api/share";

import { applyShareUserPolicyBatch, parseUserParallelLimit, shareParallelCeiling, toggleUserParallelUnlimited, updateUserParallelInput, userParallelDraft } from "./share-user-policy-batch";

function grants(): ShareUserGrantMap {
  return {
    "alice@example.com": {
      email: "alice@example.com",
      role: "shareto",
      active: true,
      revision: 7,
      entitlementId: "entitlement-1",
      policy: {
        parallelLimit: 2,
        tokenLimit: 1_000,
        tokenPeriod: "day",
        expiresAt: 1_800_000_000_000,
      },
    },
    "bob@example.com": {
      email: "bob@example.com",
      role: "shareto",
      active: true,
      policy: {
        parallelLimit: 4,
        tokenLimit: 5_000,
        tokenPeriod: "week",
      },
    },
  };
}

describe("applyShareUserPolicyBatch", () => {
  it("overwrites only the selected policy groups", () => {
    const source = grants();
    const updated = applyShareUserPolicyBatch(
      source,
      new Set(["alice@example.com", "bob@example.com"]),
      {
        parallelLimit: { value: 8 },
        expiresAt: { value: undefined },
      },
    );

    expect(updated["alice@example.com"].policy).toEqual({
      parallelLimit: 8,
      tokenLimit: 1_000,
      tokenPeriod: "day",
      expiresAt: undefined,
    });
    expect(updated["bob@example.com"].policy).toEqual({
      parallelLimit: 8,
      tokenLimit: 5_000,
      tokenPeriod: "week",
      expiresAt: undefined,
    });
    expect(updated["alice@example.com"].revision).toBe(7);
    expect(updated["alice@example.com"].entitlementId).toBe("entitlement-1");
    expect(source["alice@example.com"].policy.parallelLimit).toBe(2);
  });

  it("updates the token policy only for selected users", () => {
    const updated = applyShareUserPolicyBatch(
      grants(),
      new Set([" ALICE@EXAMPLE.COM ", "missing@example.com"]),
      {
        tokenLimit: {
          value: 9_000,
          period: "sevenDays",
          periodAnchorAtMs: 1_700_000_000_000,
        },
      },
    );

    expect(updated["alice@example.com"].policy).toMatchObject({
      tokenLimit: 9_000,
      tokenPeriod: "sevenDays",
      tokenPeriodAnchorAtMs: 1_700_000_000_000,
    });
    expect(updated["bob@example.com"].policy).toEqual(
      grants()["bob@example.com"].policy,
    );
  });
});

describe("Share user concurrency editing", () => {
  it("defaults to 10, preserves unlimited, and validates the full API range", () => {
    const finite = userParallelDraft(undefined, false);
    expect(parseUserParallelLimit(finite)).toBe(10);
    expect(parseUserParallelLimit(userParallelDraft())).toBeUndefined();
    expect(parseUserParallelLimit(userParallelDraft(18))).toBe(18);
    for (const value of ["0", "-1", "1.5", "1e2", "4294967296"]) {
      expect(parseUserParallelLimit(updateUserParallelInput(finite, value))).toBeNaN();
    }
    expect(parseUserParallelLimit(updateUserParallelInput(finite, "4294967295"))).toBe(4294967295);
    const entered = updateUserParallelInput(finite, "19");
    const unlimited = toggleUserParallelUnlimited(updateUserParallelInput(entered, "1.5"), true);
    expect(parseUserParallelLimit(unlimited)).toBeUndefined();
    expect(parseUserParallelLimit(toggleUserParallelUnlimited(unlimited, false))).toBe(19);
  });

  it("names the Share total only when it is the lower limit", () => {
    expect(shareParallelCeiling(userParallelDraft(undefined, false), 8)).toBe(8);
    expect(shareParallelCeiling(userParallelDraft(), 8)).toBe(8);
    expect(shareParallelCeiling(userParallelDraft(9), 8)).toBe(8);
    expect(shareParallelCeiling(userParallelDraft(8), 8)).toBeUndefined();
    expect(shareParallelCeiling(userParallelDraft(50), undefined)).toBeUndefined();
    expect(shareParallelCeiling(updateUserParallelInput(userParallelDraft(9), "x"), 8)).toBeUndefined();
  });

  it("clears the concurrency limit for a mixed batch and keeps each quota unit", () => {
    const source = grants();
    const usd = { limitUsdMicros: "1000000", tariffPolicyId: "api-equivalent-v1" } as const;
    source["alice@example.com"].policy.valueQuota = usd;
    delete source["alice@example.com"].policy.tokenLimit;
    const updated = applyShareUserPolicyBatch(source, new Set(Object.keys(source)), {
      parallelLimit: { value: undefined },
    });
    expect(updated["alice@example.com"].policy.parallelLimit).toBeUndefined();
    expect(updated["bob@example.com"].policy.parallelLimit).toBeUndefined();
    expect(updated["alice@example.com"].policy.valueQuota).toEqual(usd);
    expect(updated["bob@example.com"].policy.valueQuota).toBeUndefined();
  });
});
