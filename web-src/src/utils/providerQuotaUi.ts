import { createContext } from "react";
import type { TFunction } from "i18next";
import { getOauthQuotaRefreshIntervalMs } from "@/lib/query/oauthQuotaRefresh";
import { QuotaRefreshError } from "@/lib/query/oauthQuotaSnapshot";
import type { QuotaFailureReason } from "@/types/subscription";

/** Tooltip for provider card quota/usage refresh buttons. */
export const PROVIDER_REFRESH_TITLE_KEY = "provider.refreshProviderInfo";

export function resolveQuotaQueriedAt(
  queriedAt: number | null | undefined,
  manualRefreshAt: number | null,
): number | null {
  const persisted =
    typeof queriedAt === "number" && Number.isFinite(queriedAt) && queriedAt > 0
      ? queriedAt
      : null;
  if (persisted === null) return manualRefreshAt;
  if (manualRefreshAt === null) return persisted;
  return Math.max(persisted, manualRefreshAt);
}

const hour = 3_600_000;
const windowHours: Record<string, number> = {
  five_hour: 5, "5_hour": 5,
  daily: 24, "1_day": 24, "24_hour": 24,
  seven_day: 168, weekly: 168, weekly_limit: 168, grok_weekly: 168, "7_day": 168,
  "30_day": 720, monthly: 720, grok_monthly: 720,
};

export const QuotaIntervalContext = createContext(getOauthQuotaRefreshIntervalMs(undefined));

export function quotaFreshness(
  now: number,
  observed: number | null | undefined,
  interval: number,
  failed: boolean,
  name = "",
  resetsAt?: string | number | null,
): "current" | "stale" | "reset" {
  const reset = typeof resetsAt === "string" ? Date.parse(resetsAt) : resetsAt;
  const age = observed && observed > 0 ? now - observed : 0;
  const duration = name.startsWith("seven_day_") ? 168 : windowHours[name];
  if (reset != null && Number.isFinite(reset) ? reset <= now : duration && age >= duration * hour) {
    return "reset";
  }
  return failed || age > Math.max(hour, 2 * interval) ? "stale" : "current";
}

export function quotaFailureText(t: TFunction, reason: QuotaFailureReason) {
  const key = ["network", "rate_limited", "login", "service", "unreadable"].includes(reason) ? reason : "other";
  return t(`subscription.freshness.${key}`);
}

export function quotaRefreshToast(t: TFunction, error: unknown) {
  const reason = error instanceof QuotaRefreshError ? error.reason : "other";
  return t("subscription.freshness.toast", { reason: quotaFailureText(t, reason) });
}

export function quotaTimeLabel(
  t: TFunction, observed: number | null | undefined, now: number,
  stale: boolean, failure?: string,
): string {
  if (!observed && failure) return t("subscription.freshness.empty", { reason: failure });
  const time = observed ? formatRelativeTime(observed, now, t) : t("provider.quotaNeverUpdated");
  if (!stale) return time;
  const label = observed ? t("subscription.freshness.dataFrom", { time }) : t("subscription.freshness.old");
  return failure ? label + " · " + t("subscription.freshness.failed", { reason: failure }) : label;
}

/** 格式化相对时间（与 UsageFooter 一致） */
export function formatRelativeTime(
  timestamp: number,
  now: number,
  t: (key: string, options?: { count?: number }) => string,
): string {
  const diff = Math.floor((now - timestamp) / 1000);
  if (diff < 60) return t("usage.justNow");
  if (diff < 3600)
    return t("usage.minutesAgo", { count: Math.floor(diff / 60) });
  if (diff < 86400)
    return t("usage.hoursAgo", { count: Math.floor(diff / 3600) });
  return t("usage.daysAgo", { count: Math.floor(diff / 86400) });
}
