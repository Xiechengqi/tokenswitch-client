import type { ClaudeLimitResets, ClaudeResetGrant } from "@/types/subscription";

type Translate = (key: string, options?: Record<string, unknown>) => string;
export const resetLabels = { full: "Full reset", fiveHour: "5h reset", weekly: "Weekly reset", fable: "Fable reset", other: "Limit Reset" };
const states = {
  ready: "available", needsLimit: "at limit only", cooldown: "cooldown", blocked: "unavailable",
  scheduled: "scheduled", paused: "paused", ineligible: "ineligible", stale: "cached",
};

export function utcTime(at: number) {
  return new Date(at).toISOString().slice(0, 16).replace("T", " ") + " UTC";
}

export function resetDeadlines(status?: ClaudeLimitResets | null) {
  if (!status?.grants.length) return [];
  return [status.fetchedAtMs + 300_000, status.cooldownUntilMs,
    ...status.grants.flatMap(g => [g.startsAtMs, g.expiresAtMs])]
    .filter((at): at is number => typeof at === "number");
}

export function currentResetGrants(status: ClaudeLimitResets | null | undefined, now: number) {
  return (status?.grants ?? []).filter(g => g.resetsLeft > 0 && (g.expiresAtMs == null || g.expiresAtMs > now))
    .sort((a, b) => (a.expiresAtMs ?? Infinity) - (b.expiresAtMs ?? Infinity));
}

export function resetStale(status: ClaudeLimitResets, now: number) {
  // The response can be newer than the last UI tick. Allow small differences between the two clocks.
  return status.stale || status.fetchedAtMs > now + 30_000 || now >= status.fetchedAtMs + 300_000 ||
    (status.cooldownUntilMs != null && now >= status.cooldownUntilMs);
}

export function resetDescription(g: ClaudeResetGrant, stale: boolean, t?: Translate) {
  const state = stale ? "stale" : g.state;
  const expiry = g.expiresAtMs && utcTime(g.expiresAtMs);
  return [
    resetLabels[g.kind] + " ×" + g.resetsLeft,
    t ? t("claudeReset." + state) : states[state],
    expiry && (t ? t("claudeReset.expires", { time: expiry }) : "expires " + expiry),
  ].filter(Boolean).join(" ");
}

// A held grant may require a limit or another live eligibility check. It is
// counted in the subscription summary but never authorizes a redemption.
export function heldResetGrants(status: ClaudeLimitResets | null | undefined, now: number) {
  if (!status?.eligible) return [];
  return currentResetGrants(status, now).filter(g =>
    g.state !== "paused" && g.state !== "ineligible" && g.state !== "scheduled" &&
    (g.startsAtMs == null || g.startsAtMs <= now));
}
