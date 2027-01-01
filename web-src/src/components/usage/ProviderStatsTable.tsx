import { useTranslation } from "react-i18next";

import { ProviderIcon } from "@/components/ProviderIcon";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { useProviderBundles } from "@/lib/query/usage";
import type { UsageApp, UsageFilters, UsageRangeSelection } from "@/types/usage";
import { TokenAmount } from "./TokenAmount";
import { successRate, fmtInt, usageLabels, getLocaleFromLanguage } from "./format";

const APP_ICONS: Record<UsageApp, string> = {
  claude: "claude",
  codex: "openai",
  gemini: "gemini",
};

interface ProviderStatsTableProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs: number;
}

export function ProviderStatsTable({ range, filters, refreshIntervalMs }: ProviderStatsTableProps) {
  const { t, i18n } = useTranslation();
  const response = useProviderBundles({
    range,
    filters,
    options: { refetchInterval: refreshIntervalMs || false },
  });
  const rows = response.data?.data ?? [];
  const label = usageLabels(t, rows);
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");

  return (
    <div className="overflow-x-auto rounded-md border bg-card">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>{t("usage.providerBundle", "服务")}</TableHead>
            <TableHead>{t("usage.surfaces", "应用接口")}</TableHead>
            <TableHead className="text-right">{t("usage.requests", "请求数")}</TableHead>
            <TableHead className="text-right">{t("usage.tokens", "Tokens")}</TableHead>
            <TableHead className="text-right">{t("usage.successRate", "成功率")}</TableHead>
            <TableHead className="text-right">{t("usage.avgLatency", "平均耗时")}</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {response.isLoading ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("common.loading", "加载中")}</TableCell></TableRow>
          ) : response.isError ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("usage.queryFailed", "读取失败")}</TableCell></TableRow>
          ) : rows.length === 0 ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("usage.noData", "暂无数据")}</TableCell></TableRow>
          ) : (
            rows.map((row) => {
              const service = label(row);
              return (
                <TableRow key={row.bundleId}>
                  <TableCell>
                    <div className="max-w-48 truncate font-medium" title={service.name}>{service.name}</div>
                    {service.shortId && <div className="font-mono text-xs text-muted-foreground">{service.shortId}</div>}
                  </TableCell>
                  <TableCell>
                    <div className="flex min-w-[120px] items-center gap-2">
                      {row.supportedApps.map((app) => (
                        <span key={app} title={t(`usage.appFilter.${app}`, app)}>
                          <ProviderIcon icon={APP_ICONS[app]} name={app} size={18} />
                        </span>
                      ))}
                    </div>
                    <div className="mt-1 text-xs text-muted-foreground">
                      {row.surfaces.map((surface) => `${t(`usage.appFilter.${surface.app}`)} ${fmtInt(surface.metrics.requestCount, locale)}`).join(" · ")}
                    </div>
                  </TableCell>
                  <TableCell className="text-right tabular-nums">{fmtInt(row.metrics.requestCount, locale)}</TableCell>
                  <TableCell className="text-right tabular-nums"><TokenAmount value={row.metrics.processedTokens} locale={locale} /></TableCell>
                  <TableCell className="text-right tabular-nums">{successRate(row.metrics)}</TableCell>
                  <TableCell className="text-right tabular-nums">{row.metrics.averageEndToEndMs == null ? "-" : `${Math.round(row.metrics.averageEndToEndMs)} ms`}</TableCell>
                </TableRow>
              );
            })
          )}
        </TableBody>
      </Table>
    </div>
  );
}
