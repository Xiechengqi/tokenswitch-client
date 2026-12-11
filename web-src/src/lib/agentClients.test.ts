import { describe, expect, it } from "vitest";

import {
  AGENT_CLIENT_FAMILIES,
  UNRECORDED_CLIENT,
  agentClientLabel,
  clientCompatibilityFor,
  isCompatibilityReviewDue,
  compatibilityLimitation,
} from "./agentClients";

const names = { unrecorded: "Not recorded", other: "Other client" };

describe("agent clients", () => {
  it("labels families with versions and keeps unknown keys readable", () => {
    expect(agentClientLabel("codex", "0.175.0", names)).toBe("Codex 0.175.0");
    expect(agentClientLabel("workbuddy", null, names)).toBe("WorkBuddy");
    expect(agentClientLabel("other", "1.0.0", names)).toBe("Other client 1.0.0");
    expect(agentClientLabel(UNRECORDED_CLIENT, null, names)).toBe("Not recorded");
    expect(agentClientLabel(undefined, undefined, names)).toBe("Not recorded");
    expect(agentClientLabel("future-client", "2.0.0", names)).toBe("future-client 2.0.0");
  });

  it("reads the audited registry and compatibility contracts", () => {
    expect(AGENT_CLIENT_FAMILIES.map((family) => family.key)).toContain("workbuddy");
    const devin = clientCompatibilityFor("devin_oauth");
    expect(devin.map((entry) => entry.client)).toEqual(["claude-code", "codex", "workbuddy"]);
    expect(clientCompatibilityFor(undefined)).toEqual([]);
    expect(clientCompatibilityFor("not_a_provider")).toEqual([]);
    expect(compatibilityLimitation(devin[0], "zh-TW")).toBe(devin[0].limitations.zh);
    expect(compatibilityLimitation(devin[0], "ja")).toBe(devin[0].limitations.en);
  });
});

describe("isCompatibilityReviewDue", () => {
  const entry = clientCompatibilityFor("devin_oauth")[0];
  it("flags entries verified more than 60 days ago", () => {
    const verified = Date.parse(`${entry.verifiedAt}T00:00:00Z`);
    expect(isCompatibilityReviewDue(entry, verified + 59 * 86_400_000)).toBe(false);
    expect(isCompatibilityReviewDue(entry, verified + 61 * 86_400_000)).toBe(true);
    expect(isCompatibilityReviewDue({ ...entry, verifiedAt: undefined }, verified + 365 * 86_400_000)).toBe(false);
  });
});
