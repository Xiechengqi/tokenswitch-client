import { useTranslation } from "react-i18next";

import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { AgentClientName } from "@/components/AgentClientName";
import { agentClientLabel } from "@/lib/agentClients";
import { useClientUsage } from "@/lib/query/usage";
import type { ClientUsage, UsageFilters, UsageRangeSelection } from "@/types/usage";
import { fmtInt, getLocaleFromLanguage } from "./format";

interface ClientStatsTableProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs: number;
  /** Drops the timestamp columns for narrow containers such as the Provider editor. */
  compact?: boolean;
}

/**
 * Requests grouped by the agent client that sent them. The client is what the
 * caller reports in its headers, so this table helps find a client version
 * that started failing; it is not a compatibility verdict.
 */
export function ClientStatsTable({ range, filters, refreshIntervalMs, compact = false }: ClientStatsTableProps) {
  const { t, i18n } = useTranslation();
  const response = useClientUsage({ range, filters, options: { refetchInterval: refreshIntervalMs || false } });
  const rows = response.data?.data ?? [];
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");
  const columns = compact ? 4 : 6;
  const names = {
    unrecorded: t("usage.clientUnrecorded", "未记录"),
    other: t("usage.clientOther", "其他客户端"),
  };
  const time = (value?: number | null) => (value ? new Date(value).toLocaleString(locale) : "-");

  return (
    <div className="overflow-x-auto rounded-md border bg-card">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>{t("usage.client", "客户端")}</TableHead>
            <TableHead className="text-right">{t("usage.requests", "请求数")}</TableHead>
            <TableHead className="text-right">{t("usage.successRate", "成功率")}</TableHead>
            <TableHead>{t("usage.clientFailures", "失败分布")}</TableHead>
            {!compact && <TableHead>{t("usage.lastSuccess", "最近成功")}</TableHead>}
            {!compact && <TableHead>{t("usage.lastFailure", "最近失败")}</TableHead>}
          </TableRow>
        </TableHeader>
        <TableBody>
          {response.isLoading ? (
            <TableRow><TableCell colSpan={columns} className="h-28 text-center text-muted-foreground">{t("common.loading", "加载中")}</TableCell></TableRow>
          ) : response.isError ? (
            <TableRow><TableCell colSpan={columns} className="h-28 text-center text-muted-foreground">{t("usage.queryFailed", "查询失败")}</TableCell></TableRow>
          ) : rows.length === 0 ? (
            <TableRow><TableCell colSpan={columns} className="h-28 text-center text-muted-foreground">{t("usage.noData", "暂无数据")}</TableCell></TableRow>
          ) : rows.map((row) => (
            <TableRow key={`${row.clientFamily}:${row.clientVersion ?? ""}`}>
              <TableCell className="whitespace-nowrap font-medium"><AgentClientName family={row.clientFamily ?? ""} label={agentClientLabel(row.clientFamily, row.clientVersion, names)} /></TableCell>
              <TableCell className="text-right tabular-nums">{fmtInt(row.metrics.requestCount, locale)}</TableCell>
              <TableCell className="text-right tabular-nums">{row.metrics.successCount + row.metrics.failureCount > 0 ? `${row.metrics.successRate.toFixed(1)}%` : "-"}</TableCell>
              <TableCell className="max-w-[320px] text-xs text-muted-foreground"><FailureSummary row={row} locale={locale} /></TableCell>
              {!compact && <TableCell className="whitespace-nowrap text-xs text-muted-foreground">{time(row.lastSuccessAtMs)}</TableCell>}
              {!compact && <TableCell className="whitespace-nowrap text-xs text-muted-foreground">{time(row.lastFailureAtMs)}</TableCell>}
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  );
}

function FailureSummary({ row, locale }: { row: ClientUsage; locale: string }) {
  const { t } = useTranslation();
  if (row.failureOutcomes.length === 0) return <>-</>;
  const outcomes = row.failureOutcomes
    .map((item) => `${t(`usage.outcomeValue.${item.value}`, item.value)} ${fmtInt(item.requestCount, locale)}`)
    .join(" · ");
  const kinds = row.failureKinds.map((item) => `${item.value} ${fmtInt(item.requestCount, locale)}`).join(" · ");
  return (
    <span className="block truncate" title={kinds ? `${outcomes}\n${kinds}` : outcomes}>
      {outcomes}
      {kinds ? <span className="block truncate font-mono">{kinds}</span> : null}
    </span>
  );
}
