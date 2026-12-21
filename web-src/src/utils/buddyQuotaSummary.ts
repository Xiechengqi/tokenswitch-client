import type { QuotaTier } from "@/types/subscription";

type Translate = (key: string, options?: Record<string, unknown>) => string;

const ALIASES = new Map([
  ["CodeBuddy个人版拉新权益包", "buddyRegistrationCredits"],
  ["CodeBuddy个人版国内运营裂变包", "buddyCheckinCredits"],
  ["CodeBuddy个人体验版", "buddyBaseCredits"],
]);

const isBuddyPackage = (tier: QuotaTier): boolean => /^codebuddy_package_[1-9]\d*$/.test(tier.name);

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

/** A single WorkBuddy account can receive credits under many different package names. */
export function buildWorkBuddyQuotaSummary(
  tiers: QuotaTier[],
  t: Translate,
  now: number,
  partial = false,
): { text: string; details: string } {
  let used = 0;
  let limit = 0;
  let remaining = 0;
  let nextExpiry: number | null = null;
  let missingExpiry = false;
  let expired = false;
  let hasSpentCredits = false;

  for (const tier of tiers) {
    if (tier.scope && tier.scope !== "account") continue;
    if (!/^credits?$/i.test(tier.unit?.trim() ?? "") || !amount(tier)) {
      partial = true;
      continue;
    }
    if (tier.used === tier.limit) {
      hasSpentCredits = true;
      continue;
    }
    const expiry = time(tier.expiresAt);
    if (expiry !== null && expiry <= now) {
      expired = true;
      continue;
    }
    used += tier.used;
    limit += tier.limit;
    remaining += tier.limit - tier.used;
    if (expiry === null) missingExpiry = true;
    else if (nextExpiry === null || expiry < nextExpiry) nextExpiry = expiry;
  }

  if (limit === 0 || !Number.isFinite(limit)) {
    let text = t("subscription.workBuddyCreditsUnavailable");
    if (limit === 0 && !partial) {
      if (expired) text = t("subscription.buddyExpiryPending");
      else if (hasSpentCredits) text = t("subscription.workBuddyNoCredits");
    }
    return { text, details: text };
  }

  const usedText = number(used);
  const limitText = number(limit);
  const remainingText = number(remaining);
  const balance = t("subscription.buddyRemaining", {
    amount: remainingText === "0" ? "<0.01" : remainingText, unit: "credits",
  });
  // Don't render an apparently exhausted 100/100 when a tiny balance remains.
  const usage = usedText === limitText ? balance : t(
    partial ? "subscription.workBuddyPartialUsage" : "subscription.workBuddyCreditUsage",
    { used: usedText, limit: limitText },
  );
  const expiryKey = partial || missingExpiry ? "subscription.buddyNextKnownExpiry" : "subscription.buddyNextExpiry";
  const deadline = (absolute: boolean) => nextExpiry === null
    ? t("subscription.buddyExpiryUnknown")
    : t(expiryKey, { time: absolute ? new Date(nextExpiry).toLocaleString() : countdown(nextExpiry, now) });
  return {
    text: [usage, deadline(false)].join(" · "),
    details: [usage, usage !== balance && balance, deadline(true)].filter(Boolean).join("\n"),
  };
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

/** CodeBuddy retains its package breakdown and separate check-in details. */
export function buildBuddyQuotaSummary(
  tiers: QuotaTier[],
  t: Translate,
  now: number,
  partial = false,
  site?: "cn" | "intl",
): { text: string; details: string } {
  const groups: { label: string; used: number | null; limit: number | null; unit: string; fallback: string }[] = [];
  const details = [t(site === "intl" ? "intlCheckin.credits" : "subscription.buddyAmountHelp")];
  let first: Deadline | undefined;
  let waitingForCycle = false;
  let unknownExpiry = partial;
  let pending = false;
  let hasBalance = false;
  let checkinGroup: typeof groups[number] | undefined;

  for (const tier of tiers) {
    const original = tier.label?.trim() || tier.name;
    // Exact reviewed CN names only. Unknown products/plans retain vendor labels.
    const alias = site !== "intl" && isBuddyPackage(tier) ? ALIASES.get(original.replace(/\s+/g, "")) : undefined;
    const label = alias ? t(`subscription.${alias}`) : original;
    const valid = amount(tier);
    const unit = tier.unit?.trim() || "";
    const expiry = time(tier.expiresAt);
    const reset = time(tier.resetsAt);
    const expired = expiry !== null && expiry <= now;
    const amountText = valid ? `${number(tier.used!)}/${number(tier.limit!)}${unit ? ` ${unit}` : ""}` : t("subscription.numericQuotaNotExposed");
    const boundary = tier.buddyCreditBoundary;
    const at = time(boundary?.at);
    const stale = !expired && !!boundary && (at === null || at <= now);
    const periods: string[] = [];
    if (boundary && at !== null) {
      if (reset !== null && (reset !== at || boundary.kind === "cycle_end")) {
        periods.push(t("subscription.buddyCycleDetail", { time: creditDate.format(reset) }));
      }
      if (boundary.kind !== "cycle_end") {
        const key = boundary.kind === "reset"
          ? (at <= now ? "subscription.buddyPastReset" : "subscription.buddyNextReset")
          : (at <= now ? "subscription.buddyPastEstimate" : "subscription.buddyEstimatedDetail");
        periods.push(t(key, { time: creditDate.format(at) }));
      }
      periods.push(expiry === null ? t("subscription.buddyGrantUnknown")
        : t("subscription.buddyGrantDetail", { time: creditDate.format(expiry) }));
      periods.push(t("subscription.buddyBeijing"));
    } else {
      periods.push(expiry === null ? t("subscription.buddyExpiryUnknown")
        : t("subscription.buddyExpiryDetail", { time: new Date(expiry).toLocaleString() }));
      if (reset !== null) periods.push(t("subscription.buddyResetDetail", { time: new Date(reset).toLocaleString() }));
    }
    if (stale) periods.push(t("subscription.buddyCyclePending"));
    const displayLabel = stale ? t("subscription.buddyLastObserved", { amount: label }) : label;
    details.push([
      stale ? t("subscription.buddyLastObserved", { amount: `${original} ${amountText}` }) : `${original} ${amountText}`,
      valid ? t("subscription.buddyRemaining", { amount: number(tier.limit! - tier.used!), unit }) : null,
      ...periods,
    ].filter(Boolean).join(" · "));

    if (expired) {
      pending = true;
      continue;
    }
    if (stale) {
      waitingForCycle = true;
    } else if (!valid) {
      unknownExpiry = true;
    } else if (tier.limit > tier.used) {
      hasBalance = true;
      const candidate: Deadline | null = boundary && at !== null && (expiry === null || at < expiry)
        ? { at, kind: boundary.kind } : expiry !== null ? { at: expiry, kind: "expiry" } : null;
      if (!candidate) unknownExpiry = true;
      else if (!first || candidate.at < first.at ||
        (candidate.at === first.at && rank[candidate.kind] < rank[first.kind])) first = candidate;
    }

    const canMerge = alias === "buddyCheckinCredits" && valid && unit.toLowerCase() === "credits";
    if (canMerge && checkinGroup
      && Number.isFinite(checkinGroup.used! + tier.used!)
      && Number.isFinite(checkinGroup.limit! + tier.limit!)) {
      checkinGroup.used! += tier.used!;
      checkinGroup.limit! += tier.limit!;
    } else {
      const group = {
        label: displayLabel, used: valid ? tier.used! : null, limit: valid ? tier.limit! : null,
        unit: canMerge ? "credits" : unit,
        fallback: Number.isFinite(tier.utilization) && tier.utilization >= 0 && tier.utilization <= 100
          ? `${tier.utilization > 0 && tier.utilization < 0.1 ? "<0.1" : number(tier.utilization)}%`
          : t("subscription.numericQuotaNotExposed"),
      };
      groups.push(group);
      if (canMerge) checkinGroup = group;
    }
  }

  const parts = groups.map((group) => `${group.label} ${group.used !== null && group.limit !== null
    ? `${number(group.used)}/${number(group.limit)}${group.unit ? ` ${group.unit}` : ""}` : group.fallback}`);
  if (first) {
    parts.push(creditDeadlineText(first, now, unknownExpiry, t));
  } else if (hasBalance || unknownExpiry) {
    parts.push(t("subscription.buddyExpiryUnknown"));
  }
  if (pending) parts.push(t("subscription.buddyExpiryPending"));
  if (waitingForCycle) parts.push(t("subscription.buddyCyclePending"));
  return { text: parts.join(" · "), details: details.join("\n") };
}
