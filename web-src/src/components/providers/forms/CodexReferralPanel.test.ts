import { describe, expect, it } from "vitest";

import { formatReferralDate, referralCapacity } from "./CodexReferralPanel";
import type { CodexReferralEligibility } from "@/lib/api";

const eligibility: CodexReferralEligibility = {
  ok: true, shouldShow: true, statusCode: 200, programId: "p", entrypoint: "test",
  grants: [], rules: [], requiresExplicitConfirmation: false, challenged: false,
  timeFrameRules: [
    { capacityType: "send", timeFrame: "month", invitesSent: 0, invitesTotal: 10 },
    { capacityType: "reward", timeFrame: "month", invitesSent: 1, invitesTotal: 3 },
  ],
};

describe("referral capacity", () => {
  it("prefers explicit counts including zero", () => {
    const response = { ...eligibility, remainingSendCapacity: 7, remainingRewardCapacity: 0 };
    expect(referralCapacity(response, "send")).toBe(7);
    expect(referralCapacity(response, "reward")).toBe(0);
  });
  it("derives independent budgets from matching rules and uses the tightest limit", () => {
    expect(referralCapacity(eligibility, "send")).toBe(10);
    expect(referralCapacity(eligibility, "reward")).toBe(2);
    expect(referralCapacity({ ...eligibility, timeFrameRules: [...eligibility.timeFrameRules,
      { capacityType: "reward", timeFrame: "day", invitesTotal: 1, invitesSent: 0 },
    ] }, "reward")).toBe(1);
  });
  it("leaves missing or incomplete reward evidence unknown even with spare invites", () => {
    for (const rule of [
      { capacityType: "send", invitesTotal: 10, invitesSent: 0 },
      { invitesTotal: 10, invitesSent: 0 },
      { capacityType: "reward", invitesTotal: 10 },
      { capacityType: "reward", invitesTotal: 10, invitesSent: -1 },
    ]) {
      expect(referralCapacity({ ...eligibility, timeFrameRules: [rule] }, "reward")).toBeNull();
    }
  });
});

describe("formatReferralDate", () => {
  it("returns null for missing or invalid upstream timestamps", () => {
    expect(formatReferralDate(null, "en")).toBeNull();
    expect(formatReferralDate("not-a-date", "en")).toBeNull();
  });

  it("returns null when the locale cannot be formatted", () => {
    expect(
      formatReferralDate("2026-08-09T12:00:00Z", "invalid_locale"),
    ).toBeNull();
  });

  it("formats a valid upstream timestamp", () => {
    expect(formatReferralDate("2026-08-09T12:00:00Z", "en")).toBeTruthy();
  });
});
