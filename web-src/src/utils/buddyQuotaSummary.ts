import type { QuotaTier } from "@/types/subscription";

type Translate = (key: string, options?: Record<string, unknown>) => string;

const numberFormat = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2, useGrouping: false });
function number(value: number): string {
  return numberFormat.format(value);
}

function amount(tier: QuotaTier): tier is QuotaTier & { used: number; limit: number } {
  return typeof tier.used === "number" && Number.isFinite(tier.used) && tier.used >= 0
    && typeof tier.limit === "number" && Number.isFinite(tier.limit) && tier.limit >= tier.used;
}

function time(value: string | null | undefined): number | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function countdown(at: number, now: number): string {
  const minutes = Math.max(1, Math.floor((at - now) / 60_000));
  const hours = Math.floor(minutes / 60);
  if (hours >= 24) return `${Math.floor(hours / 24)}d${hours % 24}h`;
  return hours > 0 ? `${hours}h${minutes % 60}m` : `${minutes}m`;
}

type Deadline = { at: number; kind: "expiry" | NonNullable<QuotaTier["buddyCreditBoundary"]>["kind"] };
const rank = { expiry: 0, cycle_end: 1, reset: 1, estimated_reset: 2 };
const creditDate = new Intl.DateTimeFormat("sv-SE", {
  timeZone: "Asia/Shanghai", hourCycle: "h23", year: "numeric", month: "2-digit",
  day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
});

function creditDeadlineText(event: Deadline, now: number, partial: boolean, t: Translate): string {
  const time = countdown(event.at, now);
  if (event.kind === "expiry") {
    return t(partial ? "subscription.buddyNextKnownExpiry" : "subscription.buddyNextExpiry", { time });
  }
  const keys = {
    cycle_end: "subscription.buddyCycleEnd",
    reset: "subscription.buddyNextReset",
    estimated_reset: "subscription.buddyEstimatedReset",
  };
  const text = t(keys[event.kind], { time });
  return partial ? t("subscription.buddyPartialTime", { time: text }) : text;
}

/** Both products show the active account credit total. A verified CodeBuddy
 * billing boundary can precede the grant's expiry. Never roll that balance
 * forward into a new cycle until the provider reports the new amount. */
export function buildBuddyQuotaSummary(
  tiers: QuotaTier[],
  t: Translate,
  now: number,
  partial = false,
): { text: string; details: string } {
  let used = 0;
  let limit = 0;
  let remaining = 0;
  let first: Deadline | undefined;
  let missingExpiry = false;
  let expired = false;
  let spent = false;
  let waitingForCycle = false;
  const cycles: string[] = [];

  for (const tier of tiers) {
    if (tier.scope && tier.scope !== "account") continue;
    if (!/^credits?$/i.test(tier.unit?.trim() ?? "") || !amount(tier)) {
      partial = true;
      continue;
    }
    if (tier.used === tier.limit) {
      spent = true;
      continue;
    }
    const expiry = time(tier.expiresAt);
    if (expiry !== null && expiry <= now) {
      expired = true;
      continue;
    }

    const boundary = tier.buddyCreditBoundary;
    const at = time(boundary?.at);
    const stale = !!boundary && (at === null || at <= now);
    if (boundary && at !== null) {
      const periods: string[] = [];
      const reset = time(tier.resetsAt);
      if (reset !== null && (reset !== at || boundary.kind === "cycle_end")) {
        periods.push(t("subscription.buddyCycleDetail", { time: creditDate.format(reset) }));
      }
      if (boundary.kind !== "cycle_end") {
        const key = boundary.kind === "reset"
          ? (stale ? "subscription.buddyPastReset" : "subscription.buddyNextReset")
          : (stale ? "subscription.buddyPastEstimate" : "subscription.buddyEstimatedDetail");
        periods.push(t(key, { time: creditDate.format(at) }));
      }
      periods.push(expiry === null ? t("subscription.buddyGrantUnknown")
        : t("subscription.buddyGrantDetail", { time: creditDate.format(expiry) }));
      periods.push(t("subscription.buddyBeijing"));
      const label = tier.label?.trim() || tier.name;
      cycles.push([stale ? t("subscription.buddyLastObserved", { amount: label }) : label, ...periods].join(" · "));
    }
    if (stale) {
      waitingForCycle = true;
      continue;
    }
    used += tier.used;
    limit += tier.limit;
    remaining += tier.limit - tier.used;
    const candidate: Deadline | null = boundary && at !== null && (expiry === null || at < expiry)
      ? { at, kind: boundary.kind } : expiry !== null ? { at: expiry, kind: "expiry" } : null;
    if (!candidate) missingExpiry = true;
    else if (!first || candidate.at < first.at ||
      (candidate.at === first.at && rank[candidate.kind] < rank[first.kind])) first = candidate;
  }

  const pending = waitingForCycle ? t("subscription.buddyCyclePending") : "";
  if (limit === 0 || !Number.isFinite(limit)) {
    let text = t("subscription.workBuddyCreditsUnavailable");
    if (limit === 0 && !partial) {
      if (pending) text = pending;
      else if (expired) text = t("subscription.buddyExpiryPending");
      else if (spent) text = t("subscription.workBuddyNoCredits");
    }
    return { text, details: [text, ...cycles].join("\n") };
  }

  const usedText = number(used);
  const limitText = number(limit);
  const remainingText = number(remaining);
  const balance = t("subscription.buddyRemaining", {
    amount: remainingText === "0" ? "<0.01" : remainingText, unit: "credits",
  });
  const incomplete = partial || waitingForCycle;
  // Don't render an apparently exhausted 100/100 when a tiny balance remains.
  const usage = usedText === limitText ? balance : t(
    incomplete ? "subscription.workBuddyPartialUsage" : "subscription.workBuddyCreditUsage",
    { used: usedText, limit: limitText },
  );
  const deadline = first ? creditDeadlineText(first, now, incomplete || missingExpiry, t)
    : t("subscription.buddyExpiryUnknown");
  const absolute = first?.kind === "expiry"
    ? t(incomplete || missingExpiry ? "subscription.buddyNextKnownExpiry" : "subscription.buddyNextExpiry",
        { time: new Date(first.at).toLocaleString() })
    : first ? null : deadline;
  return {
    text: [usage, deadline, pending].filter(Boolean).join(" · "),
    details: [usage, usage !== balance && balance, absolute, ...cycles, pending].filter(Boolean).join("\n"),
  };
}
