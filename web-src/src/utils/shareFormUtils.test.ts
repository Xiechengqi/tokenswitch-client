import { describe, expect, it } from "vitest";

import type { ShareUserGrantMap, ShareUserPolicy } from "@/lib/api/share";
import { buildShareUserGrants, parseShareTokenLimit, SHARE_TOKEN_PRESETS, formatTokenAmount } from "./shareFormUtils";

const DEFAULT_POLICY: ShareUserPolicy = {
  tokenPeriod: "lifetime",
  tokenLimit: 10_000,
};

describe("buildShareUserGrants", () => {
  it("preserves Router-managed grants while rebuilding ordinary ACL grants", () => {
    const source: ShareUserGrantMap = {
      "owner@example.com": {
        email: "owner@example.com",
        role: "owner",
        active: true,
        policy: DEFAULT_POLICY,
      },
      "old@example.com": {
        email: "old@example.com",
        role: "shareto",
        active: true,
        policy: DEFAULT_POLICY,
      },
      "renter@example.com": {
        email: "renter@example.com",
        role: "shareto",
        active: true,
        policy: { tokenPeriod: "day", parallelLimit: 2 },
        manager: "routerShareMarket",
        entitlementId: "entitlement-active",
        revision: 7,
      },
      "former@example.com": {
        email: "former@example.com",
        role: "shareto",
        active: false,
        policy: { tokenPeriod: "week", tokenLimit: 5_000 },
        manager: "routerShareMarket",
        entitlementId: "entitlement-revoked",
        revision: 4,
      },
    };

    const result = buildShareUserGrants({
      source,
      ownerEmail: "OWNER@example.com",
      aclEmails: ["new@example.com", "renter@example.com"],
      defaultPolicy: DEFAULT_POLICY,
    });

    expect(result["renter@example.com"]).toBe(source["renter@example.com"]);
    expect(result["former@example.com"]).toBeUndefined();
    expect(result["old@example.com"]).toBeUndefined();
    expect(result["new@example.com"]).toMatchObject({
      email: "new@example.com",
      role: "shareto",
      active: true,
      manager: "manual",
      policy: DEFAULT_POLICY,
    });
  });

  it("writes a manual shareto over a revoked Share Market tombstone", () => {
    const source: ShareUserGrantMap = {
      "owner@example.com": {
        email: "owner@example.com",
        role: "owner",
        active: true,
        policy: DEFAULT_POLICY,
        manager: "owner",
      },
      "former@example.com": {
        email: "former@example.com",
        role: "shareto",
        active: false,
        policy: { tokenPeriod: "week", tokenLimit: 5_000 },
        manager: "routerShareMarket",
        entitlementId: "entitlement-revoked",
        revokedAtMs: 1,
        revision: 4,
      },
    };

    const result = buildShareUserGrants({
      source,
      ownerEmail: "owner@example.com",
      aclEmails: ["former@example.com"],
      defaultPolicy: DEFAULT_POLICY,
    });

    expect(result["former@example.com"]).toMatchObject({
      email: "former@example.com",
      role: "shareto",
      active: true,
      manager: "manual",
      policy: { tokenPeriod: "week", tokenLimit: 5_000 },
    });
    expect(result["former@example.com"]?.entitlementId).toBeUndefined();
    expect(result["former@example.com"]?.revokedAtMs).toBeUndefined();
  });
});

describe("Share Token amounts", () => {
  it.each([
    ["12345678", 12345678], [" 12,345,678 ", 12345678], ["5000万", 50000000],
    ["5,000 萬", 50000000], ["1.2亿", 120000000], ["1.2 億", 120000000],
    ["50M", 50000000], ["50 m", 50000000], ["1.5B", 1500000000], ["1.5 b", 1500000000],
    ["800K", 800000], ["800 k", 800000], ["0.000001M", 1], ["1.001K", 1001],
    ["0.000000010億", 1], ["9007199.254740991B", Number.MAX_SAFE_INTEGER],
    ["9007199254740991", Number.MAX_SAFE_INTEGER], ["  ", "unlimited"],
  ])("reads %s exactly", (input, expected) => {
    expect(parseShareTokenLimit(input)).toBe(expected);
  });

  it.each(["0", "-1", "0.5", "0.0001K", "1.00000000000000001", "9007199254740993",
    "9007199.254740992B", "1,23", "3,,000", "1e6", "0x10", "1MK", "xyz", "5.5.5M"])(
    "rejects %s", input => expect(parseShareTokenLimit(input)).toBe("invalid"),
  );

  it.each([
    ["zh", ["1000 万", "5000 万", "1 亿", "5 亿"]],
    ["zh-TW", ["1000 萬", "5000 萬", "1 億", "5 億"]],
    ["ja", ["1000 万", "5000 万", "1 億", "5 億"]],
    ["en", ["10M", "50M", "100M", "500M"]],
  ] as const)("labels the presets in %s", (language, labels) => {
    expect(SHARE_TOKEN_PRESETS.map(n => formatTokenAmount(n, language))).toEqual(labels);
  });
});
