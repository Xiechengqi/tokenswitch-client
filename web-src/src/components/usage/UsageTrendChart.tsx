import { useTranslation } from "react-i18next";
import {
  Area,
  AreaChart,
  CartesianGrid,
  Legend,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";

import { formatTokenAmount } from "@/utils/shareFormUtils";
import { useUsageTrends } from "@/lib/query/usage";
import type { UsageFilters, UsageRangeSelection } from "@/types/usage";
import { fmtInt, getLocaleFromLanguage } from "./format";

interface UsageTrendChartProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  rangeLabel: string;
  refreshIntervalMs: number;
}

export function UsageTrendChart({
  range,
  filters,
  rangeLabel,
  refreshIntervalMs,
}: UsageTrendChartProps) {
  const { t, i18n } = useTranslation();
  const response = useUsageTrends({
    range,
    filters,
    options: { refetchInterval: refreshIntervalMs || false },
  });
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");
  const data = (response.data?.data ?? []).map((point) => ({
    label: new Date(point.startMs).toLocaleString(locale, {
      month: "2-digit",
      day: "2-digit",
      hour: range.preset === "today" || range.preset === "1d" ? "2-digit" : undefined,
    }),
    input: point.metrics.freshInputTokens,
    output: point.metrics.outputTokens,
    cacheRead: point.metrics.cacheReadTokens,
    cacheWrite: point.metrics.cacheCreationTokens,
  }));

  return (
    <section className="rounded-md border bg-card p-4">
      <div className="mb-4 flex items-center justify-between gap-4">
        <h3 className="text-sm font-semibold">{t("usage.trends", "使用趋势")}</h3>
        <span className="truncate text-xs text-muted-foreground" title={rangeLabel}>
          {rangeLabel}
        </span>
      </div>
      <div className="h-[300px] min-w-0">
        {response.isLoading ? (
          <div className="flex h-full items-center justify-center text-sm text-muted-foreground">{t("common.loading", "加载中")}</div>
        ) : response.isError ? (
          <div className="flex h-full items-center justify-center text-sm text-muted-foreground">{t("usage.queryFailed", "读取失败")}</div>
        ) : data.length === 0 ? (
          <div className="flex h-full items-center justify-center text-sm text-muted-foreground">{t("usage.noData", "暂无数据")}</div>
        ) : <ResponsiveContainer width="100%" height="100%">
          <AreaChart data={data} margin={{ top: 8, right: 12, left: 0, bottom: 0 }}>
            <CartesianGrid strokeDasharray="3 3" vertical={false} opacity={0.35} />
            <XAxis dataKey="label" tick={{ fontSize: 11, fill: "hsl(var(--muted-foreground))" }} tickLine={false} axisLine={false} />
            <YAxis
              tick={({ x, y, payload }) => {
                const exact = fmtInt(payload.value, locale);
                return <text x={x} y={y} dy="0.35em" textAnchor="end" fontSize={11} fill="hsl(var(--muted-foreground))" aria-label={exact}>
                  <title>{exact}</title>{formatTokenAmount(Number(payload.value), locale)}
                </text>;
              }}
              tickLine={false}
              axisLine={false}
              width={66}
            />
            <Tooltip
              contentStyle={{ fontSize: 12, whiteSpace: "normal", maxWidth: "min(260px, 70vw)", backgroundColor: "hsl(var(--popover))", color: "hsl(var(--popover-foreground))" }}
              formatter={(value) => {
                const short = formatTokenAmount(Number(value), locale);
                const exact = fmtInt(value, locale);
                return <span aria-label={exact}>{short}{short !== exact && ` (${exact})`}</span>;
              }}
            />
            <Legend wrapperStyle={{ fontSize: 12 }} />
            <Area type="monotone" dataKey="input" name={t("usage.freshInput", "输入")} stroke="hsl(var(--primary-text))" fill="hsl(var(--primary-text))" fillOpacity={0.08} />
            <Area type="monotone" dataKey="output" name={t("usage.output", "输出")} stroke="hsl(var(--success))" fill="hsl(var(--success))" fillOpacity={0.06} />
            <Area type="monotone" dataKey="cacheRead" name={t("usage.cacheRead", "读取缓存")} stroke="hsl(var(--chart-cache-read))" fill="hsl(var(--chart-cache-read))" fillOpacity={0.05} />
            <Area type="monotone" dataKey="cacheWrite" name={t("usage.cacheWrite", "写入缓存")} stroke="hsl(var(--warning))" fill="hsl(var(--warning))" fillOpacity={0.05} />
          </AreaChart>
        </ResponsiveContainer>}
      </div>
    </section>
  );
}
