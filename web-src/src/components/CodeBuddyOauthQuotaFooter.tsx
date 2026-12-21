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
      {quota?.success && <BuddyUsageDetails quota={quota} />}
    </div>
  );
};

export default CodeBuddyOauthQuotaFooter;

function BuddyUsageDetails({ quota }: { quota: SubscriptionQuota }) {
  const { t } = useTranslation();
  const [windowSize, setWindowSize] = React.useState<7 | 30>(7);
  const usage = quota.providerUsage;
  const plan = quota.buddyPlan;
  const valid = hasCompleteBuddyUsage(usage);
  const end = valid ? usage!.rangeEnd! : "";
  const days = valid && usage?.days && end ? Array.from({ length: windowSize }, (_, i) => {
    const date = new Date(Date.parse(end + "T00:00:00Z") - i * DAY_MS).toISOString().slice(0, 10);
    return usage.days!.find((d) => d.date === date) ?? { date, credit: 0, requestCount: 0 };
  }) : [];
  const key = windowSize === 7 ? "usage7Days" : "usage30Days";
  const ranking = valid ? (usage?.models ?? []).filter((m) => (m[key] ?? 0) > 0)
    .sort((a, b) => b[key]! - a[key]!).slice(0, 10) : [];
  const tiers = (quota.tiers ?? []).filter((tier) => /^credits?$/i.test(tier.unit ?? ""));
  if (!plan && !days.length && !ranking.length && !(valid && usage?.requests?.length)) return null;
  const max = Math.max(1, ...days.map((d) => d.credit));
  return <details className="text-xs text-muted-foreground">
    <summary className="cursor-pointer">
      {[t("buddyOps.details"), plan?.name, typeof plan?.paid === "boolean" && t(plan.paid ? "buddyOps.paid" : "buddyOps.free"),
        plan?.partial && t("buddyOps.partial")].filter(Boolean).join(" · ")}
    </summary>
    <div className="max-h-80 space-y-2 overflow-auto py-2 [overflow-wrap:anywhere]">
      {tiers.map((tier, i) => <p key={i}>{tier.label || tier.name} · {tier.used != null && tier.limit != null
        ? (tier.limit - tier.used).toFixed(2) + " / " + tier.limit : "—"} credits
        {tier.resetsAt && <> · {t("buddyOps.renewal")} {new Date(tier.resetsAt).toLocaleString()}</>}
        {tier.expiresAt && <> · {t("buddyOps.expiry")} {new Date(tier.expiresAt).toLocaleString()}</>}</p>)}
      {valid && usage && <>
        <p>{usage.timezone} · {new Date(usage.collectedAt!).toLocaleString()}</p>
        {!!days.length && <>
          <div className="flex gap-2">
            {([7, 30] as const).map((n) => <button type="button" className="rounded border px-2 aria-pressed:text-primary"
              key={n} aria-pressed={windowSize === n} onClick={() => setWindowSize(n)}>{n}d</button>)}
            <span>{days.reduce((sum, row) => sum + row.credit, 0).toFixed(2)} credits</span>
          </div>
          {ranking.map((m) => <p key={m.model}>{m.model} · {m[key]!.toFixed(2)}</p>)}
          {days.map((day) => <div key={day.date} className="flex items-center gap-2 tabular-nums">
            {day.date}<progress className="h-1 min-w-8 flex-1" value={day.credit} max={max} />
            {day.credit.toFixed(2)} · {day.requestCount}
          </div>)}
        </>}
        {usage.requests?.length ? <details><summary className="cursor-pointer">{t("buddyOps.requests")} · {usage.requests.length}</summary>
          {usage.requests.map((row, i) => <div key={i}>{new Date(Number(row.requestTime)).toLocaleString(undefined, { timeZone: usage.timezone })} · {row.model} · {row.client} · {row.credit}</div>)}
        </details> : null}
      </>}
    </div>
  </details>;
}
