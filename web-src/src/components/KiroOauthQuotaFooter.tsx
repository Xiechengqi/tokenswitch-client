import React from "react";
import { Clock, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import type { ProviderMeta } from "@/types";
import { useKiroOauthQuota } from "@/lib/query/subscription";
import { subscriptionApi } from "@/lib/api/subscription";
import { resolveManagedAccountIdentity } from "@/lib/authBinding";
import { PROVIDER_TYPES } from "@/config/constants";
import type { AppId } from "@/lib/api";
import {
  countdownStr,
  SubscriptionQuotaView,
  utilizationColor,
} from "@/components/SubscriptionQuotaFooter";
import {
  PROVIDER_REFRESH_TITLE_KEY,
  QuotaIntervalContext,
  quotaFailureText,
  quotaFreshness,
  quotaRefreshToast,
  quotaTimeLabel,
  resolveQuotaQueriedAt,
} from "@/utils/providerQuotaUi";
import { ProviderQuotaMetaRow } from "@/components/providers/ProviderQuotaMetaRow";
import { refreshOauthQuotaAndReload } from "@/lib/query/oauthQuotaSnapshot";

interface KiroOauthQuotaFooterProps {
  meta?: ProviderMeta;
  appId?: AppId;
  providerId?: string;
  inline?: boolean;
  isCurrent?: boolean;
}

const KiroOauthQuotaFooter: React.FC<KiroOauthQuotaFooterProps> = ({
  meta,
  inline = false,
}) => {
  const { t, i18n } = useTranslation();
  const intervalMs = React.useContext(QuotaIntervalContext);
  const refreshTitle = t(PROVIDER_REFRESH_TITLE_KEY, {
    defaultValue: "供应商信息刷新",
  });
  const [lastManualRefreshAt, setLastManualRefreshAt] = React.useState<
    number | null
  >(null);
  const [manualRefreshLoading, setManualRefreshLoading] = React.useState(false);
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useKiroOauthQuota(meta, { enabled: true });
  const identity = resolveManagedAccountIdentity(
    meta,
    PROVIDER_TYPES.KIRO_OAUTH,
  );
  const accountId = identity?.accountId ?? null;
  const handleRefresh = React.useCallback(async () => {
    if (manualRefreshLoading) return;
    setManualRefreshLoading(true);
    try {
      await refreshOauthQuotaAndReload(
        () =>
          subscriptionApi.refreshOauthQuota(
            "kiro_oauth",
            accountId,
            undefined,
            undefined,
            undefined,
            true,
            identity?.authIdentityGeneration,
          ),
        () => refetch(),
      );
      setLastManualRefreshAt(Date.now());
    } finally {
      setManualRefreshLoading(false);
    }
  }, [
    accountId,
    identity?.authIdentityGeneration,
    manualRefreshLoading,
    refetch,
  ]);
  const effectiveLoading = loading || manualRefreshLoading;
  const reportRefreshError = React.useCallback(
    (error: unknown) =>
      toast.error(quotaRefreshToast(t, error)),
    [t],
  );

  const displayQueriedAt = resolveQuotaQueriedAt(
    quota?.refreshedAt ?? quota?.queriedAt,
    quota?.refreshFailure ? null : lastManualRefreshAt,
  );

  const [now, setNow] = React.useState(Date.now());
  React.useEffect(() => {
    if (quota?.queriedAt && quota.queriedAt > 0) {
      setLastManualRefreshAt(null);
    }
  }, [quota?.queriedAt]);

  React.useEffect(() => {
    if (!displayQueriedAt && !quota?.tiers.some(tier => tier.resetsAt)) return;
    const interval = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(interval);
  }, [displayQueriedAt, quota?.tiers]);

  const tier = quota?.tiers?.find(
    (item) => item.name === "kiro_agentic_requests",
  );
  const status = quotaFreshness(now, displayQueriedAt, intervalMs, !!quota?.refreshFailure, tier?.name, tier?.resetsAt);
  const creditUsed = tier?.used;
  const creditLimit = tier?.limit;

  if (
    !quota?.success ||
    status === "reset" ||
    !tier ||
    typeof creditUsed !== "number" ||
    typeof creditLimit !== "number"
  ) {
    return (
      <SubscriptionQuotaView
        quota={quota}
        loading={effectiveLoading}
        refetch={handleRefresh}
        appIdForExpiredHint="kiro_oauth"
        inline={inline}
        visibleTierNames={["kiro_agentic_requests"]}
      />
    );
  }

  const failure = quota.refreshFailure && quotaFailureText(t, quota.refreshFailure.reason);
  const stale = status === "stale";
  const timeLabel = quotaTimeLabel(t, displayQueriedAt, now, stale, failure || undefined);
  const used = formatCredits(creditUsed, i18n.language);
  const limit = formatCredits(creditLimit, i18n.language);
  const utilization = Math.round(tier.utilization);
  const resetCountdown = countdownStr(tier.resetsAt, now);
  const resetDate = formatResetDate(tier.resetsAt, i18n.language);
  const credentialMessage = quota.credentialMessage?.trim();
  const usageText = t("subscription.kiroCreditsUsage", {
    used,
    limit,
    defaultValue: `${used} used / ${limit} covered in plan`,
  });
  const planTitle = credentialMessage
    ? formatKiroPlanTitle(credentialMessage)
    : null;

  if (inline) {
    return (
      <div className="flex min-w-0 max-w-full flex-col items-end gap-1 text-xs [overflow-wrap:anywhere]">
        <ProviderQuotaMetaRow
          timeLabel={timeLabel}
          failed={!!failure}
          loading={effectiveLoading}
          onRefresh={(event) => {
            event.stopPropagation();
            void handleRefresh().catch(reportRefreshError);
          }}
          refreshTitle={refreshTitle}
        />
        <div className="flex max-w-full flex-wrap items-center justify-end gap-1.5">
          {planTitle && (
            <KiroPlanBadge
              title={credentialMessage ?? planTitle}
              label={planTitle}
            />
          )}
          <span className={stale ? "font-medium tabular-nums text-muted-foreground" : "font-medium tabular-nums text-foreground"}>
            {used}/{limit}
          </span>
          <span
            className={`font-semibold tabular-nums ${stale ? "text-muted-foreground" : utilizationColor(tier.utilization)}`}
          >
            {t("subscription.utilization", { value: utilization })}
          </span>
          {resetCountdown && (
            <span className="text-muted-foreground flex items-center gap-px">
              <Clock size={10} />
              {resetCountdown}
            </span>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="mt-3 rounded-xl border border-border-default bg-card px-4 py-3 shadow-sm">
      <div className="flex items-center justify-between mb-2">
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            {planTitle && (
              <KiroPlanBadge
                title={credentialMessage ?? planTitle}
                label={planTitle}
              />
            )}
            <span className="min-w-0 truncate text-xs font-medium text-muted-foreground">
              {t("subscription.kiroEstimatedUsage", {
                defaultValue: "Estimated Usage",
              })}
            </span>
            {resetDate && (
              <span className="flex-shrink-0 text-xs font-normal text-muted-foreground">
                {t("subscription.kiroResetsOn", {
                  date: resetDate,
                  defaultValue: `resets on ${resetDate}`,
                })}
              </span>
            )}
          </div>
        </div>
        <div className="flex items-center gap-2">
          {(displayQueriedAt || failure) && (
            <span className="text-[10px] text-muted-foreground flex items-center gap-1">
              <Clock size={10} />
              {timeLabel}
            </span>
          )}
          <button
            onClick={() => void handleRefresh().catch(reportRefreshError)}
            disabled={effectiveLoading}
            className="p-1 rounded hover:bg-muted transition-colors disabled:opacity-50"
            title={refreshTitle}
          >
            <RefreshCw
              size={12}
              className={effectiveLoading ? "animate-spin" : ""}
            />
          </button>
        </div>
      </div>

      <div className="flex items-center gap-3 text-xs">
        <span className="text-muted-foreground font-medium w-20 flex-shrink-0">
          {t("subscription.kiroCredits", { defaultValue: "Credits" })}
        </span>
        <div className="flex-1 min-w-0">
          <div className="h-2 bg-gray-100 dark:bg-gray-800 rounded-full overflow-hidden">
            <div
              className={`h-full rounded-full transition-all ${
                tier.utilization >= 90
                  ? "bg-red-700 dark:bg-red-400"
                  : tier.utilization >= 70
                    ? "bg-orange-700 dark:bg-orange-400"
                    : "bg-green-700 dark:bg-green-400"
              }`}
              style={{ width: `${Math.min(tier.utilization, 100)}%` }}
            />
          </div>
          <div className="mt-1 text-[10px] text-muted-foreground tabular-nums truncate">
            {usageText}
          </div>
        </div>
        <span
          className={`font-semibold tabular-nums flex-shrink-0 ${stale ? "text-muted-foreground" : utilizationColor(tier.utilization)}`}
        >
          {t("subscription.utilization", { value: utilization })}
        </span>
      </div>
    </div>
  );
};

function KiroPlanBadge({ title, label }: { title: string; label: string }) {
  return (
    <span
      className="inline-flex max-w-28 flex-shrink-0 items-center rounded-md border border-blue-200 bg-blue-50 px-1.5 py-0.5 text-[10px] font-medium text-blue-700 dark:border-blue-700 dark:bg-blue-900/30 dark:text-blue-300"
      title={title}
    >
      <span className="min-w-0 truncate">{label}</span>
    </span>
  );
}

function formatKiroPlanTitle(value: string): string {
  return value
    .trim()
    .split(/\s+/)
    .map((word) => {
      const lower = word.toLowerCase();
      if (lower === "kiro") return "Kiro";
      if (lower === "oauth") return "OAuth";
      if (lower.startsWith("pro")) return `Pro${word.slice(3)}`;
      return `${word.charAt(0).toUpperCase()}${word.slice(1).toLowerCase()}`;
    })
    .join(" ");
}

function formatCredits(value: number, locale: string): string {
  return new Intl.NumberFormat(locale, {
    maximumFractionDigits: value % 1 === 0 ? 0 : 2,
    useGrouping: false,
  }).format(value);
}

function formatResetDate(
  value: string | null | undefined,
  locale: string,
): string | null {
  if (!value) return null;
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return null;
  return new Intl.DateTimeFormat(locale, {
    month: "2-digit",
    day: "2-digit",
  }).format(date);
}

export default KiroOauthQuotaFooter;
