import { Activity, CheckCircle2, Clock3, DatabaseZap } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useUsageOverview } from "@/lib/query/usage";
import type { UsageFilters, UsageRangeSelection } from "@/types/usage";
import { formatTokenAmount } from "@/utils/shareFormUtils";
import { TokenAmount } from "./TokenAmount";
import { UsagePeople } from "./UsagePeople";
import type { ShareReport } from "./shareUsage";
import { FailureReasons } from "./FailureReasons";
import { UsageRecord } from "./UsageRecord";
import { successRate, fmtInt, getLocaleFromLanguage } from "./format";

interface UsageHeroProps {
  report: ShareReport;
  onUser: (email?: string) => void;
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs: number;
  onRecords: (filters: UsageFilters) => void;
}

export function UsageHero({ range, filters, refreshIntervalMs, onRecords, report, onUser }: UsageHeroProps) {
  const { t, i18n } = useTranslation();
  const response = useUsageOverview({
    range,
    filters,
    options: { refetchInterval: refreshIntervalMs || false },
  });
  if (response.isError) return <p role="alert">{t("usage.queryFailed")}</p>;
  const overview = response.data?.data;
  const metrics = overview?.metrics;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");

  const items = [
    {
      label: t("usage.processedTokens", "Token 用量"),
      value: <TokenAmount value={metrics?.processedTokens ?? 0} locale={locale} />,
      detail: <>
        {!!metrics?.missingUsageOnSuccessCount && <UsageRecord metrics={metrics} onRecords={onRecords} detail />}
        {!!metrics?.supplementalTokens && <div role="group" title={fmtInt(metrics.supplementalTokens, locale)}
          aria-label={t("usage.supplementalTokens", { value: fmtInt(metrics.supplementalTokens, locale) })}>
          <span aria-hidden>{t("usage.supplementalTokens", { value: formatTokenAmount(metrics.supplementalTokens, locale) })}</span>
        </div>}
      </>,
      icon: DatabaseZap,
      tone: "text-blue-600 dark:text-blue-400",
    },
    {
      label: t("usage.totalRequests", "请求数"),
      value: fmtInt(metrics?.requestCount ?? 0, locale),
      detail: metrics?.pendingCount ? t("usage.pendingRequests", { count: metrics.pendingCount }) : null,
      icon: Activity,
      tone: "text-neutral-700 dark:text-neutral-300",
    },
    {
      label: t("usage.successRate", "成功率"),
      value: successRate(metrics),
      detail: [
        metrics?.serviceFailureCount ? `${t("usage.failureClass.service")} ${metrics.serviceFailureCount}` : "",
        metrics?.unknownFailureCount ? `${t("usage.failureClass.unknown")} ${metrics.unknownFailureCount}` : "",
      ].filter(Boolean).join(" · "),
      icon: CheckCircle2,
      tone: "text-emerald-600 dark:text-emerald-400",
    },
    {
      label: t("usage.avgEndToEnd", "平均耗时"),
      value:
        metrics?.averageEndToEndMs != null
          ? `${Math.round(metrics.averageEndToEndMs)} ms`
          : "-",
      detail:
        metrics?.averageFirstTokenMs != null
          ? t("usage.avgFirstTokenValue", {
              value: Math.round(metrics.averageFirstTokenMs),
              defaultValue: "首字 {{value}} ms",
            })
          : t("usage.noFirstToken", "暂无首字耗时"),
      icon: Clock3,
      tone: "text-cyan-600 dark:text-cyan-400",
    },
  ];

  return (
    <>
      <div className="grid grid-cols-2 gap-2 md:grid-cols-4 md:gap-3">
        {items.map(({ label, value, detail, icon: Icon, tone }) => (
          <div key={label} className="min-w-0 [overflow-wrap:anywhere] rounded-md border bg-card p-3 sm:px-4">
            <div className="flex items-center justify-between gap-3 text-xs text-muted-foreground">
              <span>{label}</span>
              <Icon className={`h-4 w-4 shrink-0 ${tone}`} />
            </div>
            <div className="mt-2 text-lg sm:text-2xl font-semibold tabular-nums">{response.isLoading ? "-" : value}</div>
            <div className="mt-1 text-xs text-muted-foreground">
              {response.isLoading ? null : detail}
            </div>
          </div>
        ))}
      </div>
      {!response.isLoading && metrics && <UsagePeople report={report} total={metrics} selected={filters.userEmail} onSelect={onUser} />}
      {overview && overview.metrics.failureCount > 0 && <FailureReasons overview={overview} onRecords={onRecords} />}
    </>
  );
}
