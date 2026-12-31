import React from "react";
import { RefreshCw, AlertCircle, Clock } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import type { ProviderMeta } from "@/types";
import { useCopilotQuota } from "@/lib/query/copilot";
import { subscriptionApi } from "@/lib/api/subscription";
import type { AppId } from "@/lib/api";
import { resolveManagedAccountIdentity } from "@/lib/authBinding";
import { PROVIDER_TYPES } from "@/config/constants";
import { countdownStr, utilizationColor } from "@/components/SubscriptionQuotaFooter";
import type { QuotaTier } from "@/types/subscription";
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
import {
  formatOauthQuotaRetryDelay,
  refreshOauthQuotaAndReload,
} from "@/lib/query/oauthQuotaSnapshot";

interface CopilotQuotaFooterProps {
  meta?: ProviderMeta;
  appId?: AppId;
  providerId?: string;
  inline?: boolean;
  /** 是否为当前激活的供应商 */
  isCurrent?: boolean;
}

const CopilotQuotaFooter: React.FC<CopilotQuotaFooterProps> = ({
  meta,
  inline = false,
}) => {
  const { t } = useTranslation();
  const intervalMs = React.useContext(QuotaIntervalContext);
  const refreshTitle = t(PROVIDER_REFRESH_TITLE_KEY, {
    defaultValue: "供应商信息刷新",
  });
  const [lastManualRefreshAt, setLastManualRefreshAt] = React.useState<
    number | null
  >(null);
  const [manualRefreshLoading, setManualRefreshLoading] = React.useState(false);
  const identity = resolveManagedAccountIdentity(
    meta,
    PROVIDER_TYPES.GITHUB_COPILOT,
  );
  const accountId = identity?.accountId ?? null;

  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useCopilotQuota(accountId, identity?.authIdentityGeneration ?? null, {
    enabled: true,
  });
  const handleRefresh = React.useCallback(async () => {
    if (manualRefreshLoading) return;
    setManualRefreshLoading(true);
    try {
      await refreshOauthQuotaAndReload(
        () =>
          subscriptionApi.refreshOauthQuota(
            "github_copilot",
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
    const serverRefreshedAt = quota?.refreshedAt ?? quota?.queriedAt;
    if (serverRefreshedAt && serverRefreshedAt > 0) {
      setLastManualRefreshAt(null);
    }
  }, [quota?.queriedAt, quota?.refreshedAt]);

  React.useEffect(() => {
    if (!displayQueriedAt && !quota?.tiers.some(tier => tier.resetsAt) && !quota?.nextRefreshAt) return;
    const interval = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(interval);
  }, [displayQueriedAt, quota?.tiers, quota?.nextRefreshAt]);

  if (!quota) return null;

  const failure = quota.refreshFailure && quotaFailureText(t, quota.refreshFailure.reason);
  const stale = quotaFreshness(now, displayQueriedAt, intervalMs, !!failure) === "stale";
  const timeLabel = quotaTimeLabel(t, displayQueriedAt, now, stale, failure || undefined);
  const isReset = (tier: QuotaTier) =>
    quotaFreshness(now, displayQueriedAt, intervalMs, !!failure, tier.name, tier.resetsAt) === "reset";

  // API 调用失败
  if (!quota.success) {
    const retryDelay = formatOauthQuotaRetryDelay(quota.nextRefreshAt, now);
    const retryText = retryDelay
      ? t("subscription.retryAfter", { time: retryDelay })
      : null;
    const statusText = [failure ? timeLabel : t("subscription.queryFailed"), retryText]
      .filter(Boolean)
      .join(" · ");
    const refreshDisabled = effectiveLoading || Boolean(retryDelay);
    const failureRefreshTitle = retryText || refreshTitle;
    if (failure) {
      return <ProviderQuotaMetaRow timeLabel={statusText} failed loading={refreshDisabled}
        refreshTitle={failureRefreshTitle} onRefresh={() => void handleRefresh().catch(reportRefreshError)} />;
    }
    if (inline) {
      return (
        <div className="inline-flex items-center gap-2 text-xs rounded-lg border border-border-default bg-card px-3 py-2 shadow-sm">
          <div className="flex items-center gap-1.5 text-red-500 dark:text-red-400">
            <AlertCircle size={12} />
            <span>{statusText}</span>
          </div>
          <button
            onClick={() => void handleRefresh().catch(reportRefreshError)}
            disabled={refreshDisabled}
            className="p-1 rounded hover:bg-muted transition-colors disabled:opacity-50 flex-shrink-0"
            title={failureRefreshTitle}
          >
            <RefreshCw
              size={12}
              className={effectiveLoading ? "animate-spin" : ""}
            />
          </button>
        </div>
      );
    }
    return (
      <div className="mt-3 rounded-xl border border-border-default bg-card px-4 py-3 shadow-sm">
        <div className="flex items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-2 text-red-500 dark:text-red-400">
            <AlertCircle size={14} />
            <span>{statusText}</span>
          </div>
          <button
            onClick={() => void handleRefresh().catch(reportRefreshError)}
            disabled={refreshDisabled}
            className="p-1 rounded hover:bg-muted transition-colors disabled:opacity-50 flex-shrink-0"
            title={failureRefreshTitle}
          >
            <RefreshCw
              size={12}
              className={effectiveLoading ? "animate-spin" : ""}
            />
          </button>
        </div>
      </div>
    );
  }

  const tiers = quota.tiers;
  const hints = quota.hints ?? [];
  if (tiers.length === 0 && hints.length === 0 && !failure) return null;
  const hintText = hints.map((hint) => (
    <span key={hint.name} className="text-muted-foreground">
      {t(`subscription.copilotState.${hint.reason}`, { defaultValue: hint.label ?? hint.name })}
    </span>
  ));
  const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 5 });
  const premiumLabel = (tier: QuotaTier) => tier.scope === "organization"
    ? t("subscription.copilotState.organization_exhausted")
    : t("subscription.copilotPremium");
  const usageText = (tier: QuotaTier) => {
    const percent = `${number.format(tier.utilization)}%`;
    return tier.used != null && tier.limit != null
      ? `${number.format(tier.used)}/${number.format(tier.limit)} · ${percent}`
      : percent;
  };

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
          leading={
            quota.plan ? (
              <span className="text-[10px] text-muted-foreground/70">
                {quota.plan}
              </span>
            ) : undefined
          }
        />

        <div className="flex max-w-full flex-wrap items-center justify-end gap-2">
          {tiers.map((tier) => (
            <span key={tier.name} className={stale || isReset(tier) ? "text-muted-foreground" : utilizationColor(tier.utilization)}>
              {premiumLabel(tier)} {isReset(tier) ? t("subscription.freshness.reset") : usageText(tier)} {countdownStr(tier.resetsAt, now)}
            </span>
          ))}
          {hintText}
        </div>
      </div>
    );
  }

  // 展开模式
  return (
    <div className="mt-3 rounded-xl border border-border-default bg-card px-4 py-3 shadow-sm">
      <div className="flex items-center justify-between mb-2">
        <span className="text-xs text-gray-500 dark:text-gray-400 font-medium">
          {quota.plan || t("subscription.title")}
        </span>
        <div className="flex items-center gap-2">
          {(displayQueriedAt || failure) && (
            <span className="text-[10px] text-muted-foreground/70 flex items-center gap-1">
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

      <div className="flex flex-col gap-2">
        {tiers.map((tier) => {
          const label = premiumLabel(tier);
          return (
            <div key={tier.name} className="flex items-center gap-3 text-xs">
              <span
                className="text-gray-500 dark:text-gray-400 min-w-0 font-medium"
                style={{ width: "25%" }}
              >
                {label}
              </span>
              <div className="flex-1 h-2 bg-gray-100 dark:bg-gray-800 rounded-full overflow-hidden">
                <div
                  className={`h-full rounded-full transition-all ${
                    tier.utilization >= 90
                      ? "bg-red-500"
                      : tier.utilization >= 70
                        ? "bg-orange-500"
                        : "bg-green-500"
                  }`}
                  style={{
                    width: `${Math.min(tier.utilization, 100)}%`,
                  }}
                />
              </div>
              <span
                className={`font-semibold tabular-nums ${utilizationColor(tier.utilization)}`}
              >
                {usageText(tier)}
              </span>
            </div>
          );
        })}
        {hintText}
      </div>
    </div>
  );
};

export default CopilotQuotaFooter;
