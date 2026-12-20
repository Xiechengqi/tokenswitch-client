import React from "react";
import { useTranslation } from "react-i18next";

import { SubscriptionQuotaView } from "@/components/SubscriptionQuotaFooter";
import { PROVIDER_TYPES } from "@/config/constants";
import { resolveManagedAccountIdentity } from "@/lib/authBinding";
import { subscriptionApi } from "@/lib/api/subscription";
import { refreshOauthQuotaAndReload } from "@/lib/query/oauthQuotaSnapshot";
import { useCodeBuddyOauthQuota } from "@/lib/query/subscription";
import type { ProviderMeta } from "@/types";
import type { SubscriptionQuota } from "@/types/subscription";

const DAY_MS = 86_400_000;

function siteTime(ms: number, timezone?: string) {
  return ms + (timezone === "Asia/Shanghai" ? 8 * 3_600_000 : 0);
}

function siteDay(ms: number, timezone?: string) {
  const date = new Date(siteTime(ms, timezone));
  return Number.isFinite(date.getTime()) ? date.toISOString().slice(0, 10) : null;
}

export function hasCompleteBuddyUsage(usage: SubscriptionQuota["providerUsage"]): boolean {
  return usage?.status === "complete"
    && [usage.usageToday, usage.usage7Days, usage.usageThisMonth, usage.usageTotal]
      .every((value) => typeof value === "number" && Number.isFinite(value) && value >= 0)
    && Number.isSafeInteger(usage.requestCount) && usage.requestCount! >= 0
    && /^\d{4}-\d{2}-\d{2}$/.test(usage.rangeStart ?? "")
    && /^\d{4}-\d{2}-\d{2}$/.test(usage.rangeEnd ?? "")
    && typeof usage.collectedAt === "number" && usage.collectedAt > 0
    && usage.collectedAt <= Date.now()
    && usage.rangeEnd === siteDay(usage.collectedAt, usage.timezone)
    && usage.rangeEnd === siteDay(Date.now(), usage.timezone)
    && (usage.timezone === "UTC" || usage.timezone === "Asia/Shanghai");
}

interface CodeBuddyOauthQuotaFooterProps {
  meta?: ProviderMeta;
  inline?: boolean;
}

const CodeBuddyOauthQuotaFooter: React.FC<CodeBuddyOauthQuotaFooterProps> = ({
  meta,
  inline = false,
}) => {
  const { t } = useTranslation();
  const product = meta?.providerType === PROVIDER_TYPES.WORKBUDDY_OAUTH
    ? PROVIDER_TYPES.WORKBUDDY_OAUTH : PROVIDER_TYPES.CODEBUDDY_OAUTH;
  const {
    data: quota,
    isFetching: loading,
    refetch,
  } = useCodeBuddyOauthQuota(meta, { enabled: true });
  const identity = resolveManagedAccountIdentity(
    meta,
    product,
  );
  const handleRefresh = React.useCallback(
    () => {
      if (!identity) return Promise.resolve();
      return refreshOauthQuotaAndReload(
        () =>
          subscriptionApi.refreshOauthQuota(
            product,
            identity?.accountId ?? null,
            meta?.providerType,
            undefined,
            undefined,
            true,
            identity?.authIdentityGeneration,
          ),
        () => refetch(),
      );
    },
    [identity?.accountId, identity?.authIdentityGeneration, product, meta?.providerType, refetch],
  );
  const usage = quota?.providerUsage;
  const complete = hasCompleteBuddyUsage(usage);
  const [, updateDay] = React.useReducer((day: number) => day + 1, 0);
  React.useEffect(() => {
    if (!complete) return;
    const delay = DAY_MS - (siteTime(Date.now(), usage?.timezone) % DAY_MS);
    const timer = window.setTimeout(() => {
      updateDay();
      void refetch();
    }, delay + 50);
    return () => window.clearTimeout(timer);
  }, [complete, usage?.timezone, usage?.rangeEnd, refetch]);
  const usageText =
    complete
      ? t("provider.codeBuddyUsageSummary", {
          today: usage!.usageToday!.toFixed(2),
          month: usage!.usageThisMonth!.toFixed(2),
        })
      : usage?.status === "partial" ? t("provider.codeBuddyUsagePartial")
      : usage?.status === "stalled" ? t("provider.codeBuddyUsageStalled")
      : usage ? t("provider.codeBuddyUsageUnavailable") : null;
  const usageSummary = usageText ? (
    <span className="text-xs text-muted-foreground" title={usage?.error}>
      {usageText}
    </span>
  ) : null;

  return (
    <div className="space-y-1">
      <SubscriptionQuotaView
        quota={quota}
        loading={loading}
        refetch={handleRefresh}
        appIdForExpiredHint={product}
        inline={inline}
        buddyUsageSummary={usageSummary}
      />
      {!quota?.success ? usageSummary : null}
    </div>
  );
};

export default CodeBuddyOauthQuotaFooter;
