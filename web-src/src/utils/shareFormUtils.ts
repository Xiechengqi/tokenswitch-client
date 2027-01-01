import { formatShareTokens } from "./shareUtils";
import { preservesCapabilitySchedule } from "@/lib/share-capabilities";
import type { ShareBindings } from "@/lib/api";
import type { ShareUserGrant, ShareUserGrantMap, ShareUserPolicy } from "@/lib/api/share";

const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

export function isValidShareEmail(value: string): boolean {
  return value === "token@localhost" || EMAIL_PATTERN.test(value);
}

/** Every policy field the Server enforces, the USD quota included. */
export function sharePolicyKey(policy: ShareUserPolicy): string {
  return JSON.stringify([
    policy.parallelLimit ?? null, policy.tokenLimit ?? null,
    policy.valueQuota?.limitUsdMicros ?? null, policy.valueQuota?.tariffPolicyId ?? null,
    policy.tokenPeriod ?? "lifetime", policy.tokenPeriodAnchorAtMs ?? null, policy.expiresAt ?? null, policy.allowedOperations ?? null,
    policy.valueQuota?.unpricedUsage ?? null,
  ]);
}

/**
 * Puts an owner's edited policy on a grant that may wait for a USD policy.
 * Asking again for exactly the waiting policy changes nothing: the enforced
 * policy and the schedule both stay. Anything else becomes the grant's policy
 * and the schedule is dropped; the Server works out a new one when the Share
 * is saved. `valueMetering` is left alone so recorded USD usage is kept.
 */
export function stageGrantPolicy(grant: ShareUserGrant, policy: ShareUserPolicy): ShareUserGrant {
  return { ...grant, policy, pendingValueQuota: preservesCapabilitySchedule(grant, policy) ? grant.pendingValueQuota : undefined,
    quotaUnitConversion: grant.quotaUnitConversionPolicy === sharePolicyKey(policy) ? grant.quotaUnitConversion : undefined,
  };
}

export function uniqueSortedEmails(emails: string[]): string[] {
  return Array.from(new Set(emails)).sort();
}

export function normalizeShareEmails(emails: string[]): string[] {
  return uniqueSortedEmails(
    emails
      .map((email) => email.trim().toLowerCase())
      .filter((email) => email.length > 0 && isValidShareEmail(email)),
  );
}

export function buildShareUserGrants({
  source,
  ownerEmail,
  aclEmails,
  defaultPolicy,
}: {
  source: ShareUserGrantMap;
  ownerEmail: string;
  aclEmails: string[];
  defaultPolicy: ShareUserPolicy;
}): ShareUserGrantMap {
  const normalizedOwnerEmail = ownerEmail.trim().toLowerCase();
  const allowedEmails = new Set(
    normalizeShareEmails([normalizedOwnerEmail, ...aclEmails]),
  );
  const sourceByEmail = new Map(
    Object.values(source).map((grant) => [
      grant.email.trim().toLowerCase(),
      grant,
    ]),
  );
  const next: ShareUserGrantMap = {};

  for (const [email, grant] of sourceByEmail) {
    if (email && grant.manager === "routerShareMarket" && grant.active !== false) {
      next[email] = grant;
    }
  }
  for (const email of allowedEmails) {
    const previous = sourceByEmail.get(email);
    if (previous?.manager === "routerShareMarket" && previous.active !== false) {
      next[email] = previous;
      continue;
    }
    const reuseMarketTombstone =
      previous?.manager === "routerShareMarket" && previous.active === false;
    next[email] = {
      ...(reuseMarketTombstone ? undefined : previous),
      email,
      role: email === normalizedOwnerEmail ? "owner" : previous?.role?.startsWith("token_market") ? previous.role : "shareto",
      active: true,
      manager: email === normalizedOwnerEmail ? "owner" : "manual",
      entitlementId: undefined,
      revokedAtMs: undefined,
      policy: previous?.policy ?? { ...defaultPolicy },
    };
  }

  return next;
}

export function shareAppDisplayLabel(app: keyof ShareBindings): string {
  if (app === "claude") return "Claude";
  if (app === "codex") return "Codex";
  return "Gemini";
}

export const SHARE_EXPIRY_PRESETS = [
  { labelKey: "share.expiry.oneHour", value: 3600 },
  { labelKey: "share.expiry.sixHours", value: 6 * 3600 },
  { labelKey: "share.expiry.oneDay", value: 24 * 3600 },
  { labelKey: "share.expiry.sevenDays", value: 7 * 24 * 3600 },
  { labelKey: "share.expiry.thirtyDays", value: 30 * 24 * 3600 },
] as const;

export const SHARE_TOKEN_PRESETS = [10_000_000, 50_000_000, 100_000_000, 500_000_000] as const;

const TOKEN_PLACES: Record<string, number> = { K: 3, M: 6, B: 9, 万: 4, 萬: 4, 亿: 8, 億: 8 };

export function parseShareTokenLimit(value: string, saved?: string): number | "unlimited" | "invalid" | "legacy" {
  const text = value.trim();
  if (!text) return "unlimited";
  if (text === "0" && saved === "0") return "legacy";
  const match = /^(\d+|\d{1,3}(?:,\d{3})+|\d{1,3}(?: \d{3})+)(?:\.(\d+))?\s*([KMB万萬亿億])?$/i.exec(text);
  if (!match) return "invalid";
  // Shift the decimal point as text. Even a tiny nonzero remainder must fail
  // before conversion to Number can round it into a valid integer.
  const places = match[3] ? TOKEN_PLACES[match[3].toUpperCase()] : 0;
  const fraction = match[2] ?? "";
  if (/[1-9]/.test(fraction.slice(places))) return "invalid";
  const digits = match[1].replace(/[, ]/g, "") + fraction.slice(0, places).padEnd(places, "0");
  const amount = Number(digits);
  return Number.isSafeInteger(amount) && amount >= 1 ? amount : "invalid";
}

export function formatTokenAmount(amount: number, language: string): string {
  return formatShareTokens(amount, language).replace(/\.(\d*?)0+(?=\D|$)/, (_, digits) => digits ? "." + digits : "");
}

export const DEFAULT_SHARE_TOKEN_LIMIT_FALLBACK = 100000;
