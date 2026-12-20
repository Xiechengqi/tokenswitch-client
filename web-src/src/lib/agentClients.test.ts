import { describe, expect, it } from "vitest";
import catalog from "../../../assets/generated/agent-client-compatibility.json";

import {
  AGENT_CLIENT_FAMILIES,
  UNRECORDED_CLIENT,
  agentClientLabel,
  clientCoverageFor,
  groupClientEvidence,
  clientSummary,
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
    const devin = clientCoverageFor({ familyId: "family.devin_oauth", app: "codex" });
    expect([...clientSummary([devin]).keys()]).toEqual(expect.arrayContaining(["codex", "workbuddy"]));
    const review = devin.reviews[0];
    expect(compatibilityLimitation(review, "zh-TW")).toBe(review.publicLimitations.zh);
    expect(compatibilityLimitation(review, "ja")).toBe(review.publicLimitations.en);
    expect(clientCoverageFor({ familyId: "missing", app: "codex" }).known).toBe(false);
  });

  it("keeps candidates, observations and individual site evidence separate", () => {
    const input = { familyId: "family.workbuddy_oauth", app: "codex" };
    for (const site of [undefined, "intl"]) {
      const result = clientCoverageFor({ ...input, site });
      expect(result.conditional).toHaveLength(1);
      expect(result.reviews).toHaveLength(0);
      expect(result.candidates.map((item) => item.key)).toContain("pi");
    }
    expect(clientCoverageFor({ ...input, site: "cn" }).reviews[0].client).toBe("codex");
    expect(clientCoverageFor({ ...input, profileId: "codex.devin_oauth" }).known).toBe(false);
    expect(clientCoverageFor({ ...input, providerType: "codex_oauth" }).known).toBe(false);
  });

  it("keeps older evidence out of the count and honors the minimum build", () => {
    const input = { familyId: "family.devin_oauth", app: "codex" };
    // Pin a live review so the known issue, not fixture-only evidence, decides the summary.
    const review = {
      ...clientCoverageFor(input).reviews.find((r) => r.client === "codex")!,
      status: "supported" as const,
      verificationLevel: "live_verified" as const,
    };
    const problem = { ...review, status: "known_issue" as const, clientVersion: "1.0.0", minClientVersion: "1.10.0" };
    const scoped = clientCoverageFor({ ...input, clientBuild: "1.10.0" }, [problem, review]);
    expect(scoped.reviews[0].history).toHaveLength(1);
    expect(clientSummary([scoped]).size).toBe(0);
    for (const clientBuild of [undefined, "1.9.9", "not-a-version"]) {
      expect(clientCoverageFor({ ...input, clientBuild }, [problem]).reviews).toHaveLength(0);
    }
    const original = clientCoverageFor(input, [review]);
    expect(clientSummary([original, original]).size).toBe(1);
    expect(clientSummary([scoped, original]).get("codex")).toBe("partial");
  });
});

describe("isCompatibilityReviewDue", () => {
  const entry = clientCoverageFor({ familyId: "family.devin_oauth", app: "claude" }).reviews[0];
  it("flags entries verified more than 60 days ago", () => {
    const verified = Date.parse(`${entry.verifiedAt}T00:00:00Z`);
    expect(isCompatibilityReviewDue(entry, verified + 59 * 86_400_000)).toBe(false);
    expect(isCompatibilityReviewDue(entry, verified + 61 * 86_400_000)).toBe(true);
    expect(isCompatibilityReviewDue({ ...entry, verifiedAt: undefined }, verified + 365 * 86_400_000)).toBe(false);
  });
});

it("resolves every scoped record from the same release catalog as Router", () => {
  for (const entry of catalog.entries) {
    const coverage = clientCoverageFor({
      ...entry,
      clientBuild: (entry as { minClientVersion?: string }).minClientVersion,
    });
    const review = coverage.reviews.find((r) => r.client === entry.client && r.protocol === entry.protocol)!;
    expect([review, ...review.history].some((r) => r.clientVersion === entry.clientVersion && r.status === entry.status)).toBe(
      true,
    );
    expect(coverage.candidates.some((c) => c.key === entry.client && c.protocols.some((p) => p === entry.protocol))).toBe(false);
  }
  const devin = clientSummary(["claude", "codex"].map((app) => clientCoverageFor({ app, familyId: "family.devin_oauth" })));
  expect(devin.get("pi")).toBe("fixture");
  expect(devin.get("workbuddy")).toBe("supported");
  expect(devin.get("codebuddy")).toBe("supported");
  expect(devin.get("codex")).toBe("fixture");
  expect(devin.get("grok")).toBe("fixture");
  expect(devin.size).toBe(6);
});

it("combines identical Pi protocols and separates them when capabilities differ", () => {
  const input = clientCoverageFor({ familyId: "family.devin_oauth", app: "codex" });
  const pi = groupClientEvidence(input).filter(({ entry }) => entry.client === "pi");
  expect(pi).toHaveLength(1);
  expect(pi[0].protocols.sort()).toEqual(["chat", "responses"]);
  input.reviews = input.reviews.map((r) => (r.protocol === "chat" ? { ...r, capabilities: [] } : r));
  expect(groupClientEvidence(input).filter(({ entry }) => entry.client === "pi")).toHaveLength(2);
});
