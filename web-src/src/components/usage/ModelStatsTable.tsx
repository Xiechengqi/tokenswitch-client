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
import { useModelUsage } from "@/lib/query/usage";
import type { UsageApp, UsageFilters, UsageRangeSelection } from "@/types/usage";
import { TokenAmount } from "./TokenAmount";
import { successRate, fmtInt, usageModel, getLocaleFromLanguage } from "./format";

const APP_ICONS: Record<UsageApp, string> = { claude: "claude", codex: "openai", gemini: "gemini" };

interface ModelStatsTableProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs: number;
}

export function ModelStatsTable({ range, filters, refreshIntervalMs }: ModelStatsTableProps) {
  const { t, i18n } = useTranslation();
  const response = useModelUsage({ range, filters, options: { refetchInterval: refreshIntervalMs || false } });
  const rows = response.data?.data ?? [];
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");

  return (
    <div className="overflow-x-auto rounded-md border bg-card">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>{t("usage.surface", "应用接口")}</TableHead>
            <TableHead>{t("usage.actualModel", "实际使用的模型")}</TableHead>
            <TableHead>{t("usage.requestedModels", "请求模型")}</TableHead>
            <TableHead className="text-right">{t("usage.requests", "请求数")}</TableHead>
            <TableHead className="text-right">{t("usage.tokens", "Tokens")}</TableHead>
            <TableHead className="text-right">{t("usage.successRate", "成功率")}</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {response.isLoading ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("common.loading", "加载中")}</TableCell></TableRow>
          ) : response.isError ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("usage.queryFailed", "读取失败")}</TableCell></TableRow>
          ) : rows.length === 0 ? (
            <TableRow><TableCell colSpan={6} className="h-28 text-center text-muted-foreground">{t("usage.noData", "暂无数据")}</TableCell></TableRow>
          ) : rows.map((row) => {
            const requested = row.requestedModels.join(", ");
            const recorded = row.requestedModels.includes(row.actualModel);
            const missing = row.actualModel === "unknown" && !requested && row.metrics.blockedCount > 0;
            const model = missing ? t("usage.modelUnrecorded") : recorded ? row.actualModel : usageModel(t, row.actualModel);
            return (
              <TableRow key={`${row.app}:${row.actualModel}`}>
                <TableCell><span className="flex items-center gap-2"><ProviderIcon icon={APP_ICONS[row.app]} name={row.app} size={18} /><span>{t(`usage.appFilter.${row.app}`, row.app)}</span></span></TableCell>
                <TableCell className="max-w-[280px] font-mono text-xs [overflow-wrap:anywhere]">{model}</TableCell>
                <TableCell className="max-w-[280px] truncate font-mono text-xs text-muted-foreground" title={requested}>{requested || "-"}</TableCell>
                <TableCell className="text-right tabular-nums">{fmtInt(row.metrics.requestCount, locale)}</TableCell>
                <TableCell className="text-right tabular-nums"><TokenAmount value={row.metrics.processedTokens} locale={locale} /></TableCell>
                <TableCell className="text-right tabular-nums">{successRate(row.metrics)}</TableCell>
              </TableRow>
            );
          })}
        </TableBody>
      </Table>
    </div>
  );
}
