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
import { SERVICE_FAILURE_REASONS, type ClientUsage, type UsageFilters, type UsageRangeSelection } from "@/types/usage";
import { successRate, fmtInt, getLocaleFromLanguage } from "./format";

interface ClientStatsTableProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs?: number;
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
  const response = useClientUsage({ range, filters, options: compact ? { refetchInterval: refreshIntervalMs || false } : { dashboard: true } });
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
          ) : response.isError && !response.data ? (
            <TableRow><TableCell colSpan={columns} className="h-28 text-center text-muted-foreground">{t("usage.queryFailed", "读取失败")}</TableCell></TableRow>
          ) : rows.length === 0 ? (
            <TableRow><TableCell colSpan={columns} className="h-28 text-center text-muted-foreground">{t("usage.noData", "暂无数据")}</TableCell></TableRow>
          ) : rows.map((row) => (
            <TableRow key={`${row.clientFamily}:${row.clientVersion ?? ""}`}>
              <TableCell className="whitespace-nowrap font-medium"><AgentClientName family={row.clientFamily ?? ""} label={agentClientLabel(row.clientFamily, row.clientVersion, names)} /></TableCell>
              <TableCell className="text-right tabular-nums">{fmtInt(row.metrics.requestCount, locale)}</TableCell>
              <TableCell className="text-right tabular-nums">{successRate(row.metrics)}</TableCell>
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
  const counts = new Map<string, number>();
  if (row.failureReasons) {
    for (const [reason, count] of Object.entries(row.failureReasons)) {
      if (!count) continue;
      const group = SERVICE_FAILURE_REASONS.some(key => key === reason) ? "serviceFailure" : "failureClass";
      const label = t(`usage.${group}.${reason}`, t("usage.failureClass.unknown"));
      counts.set(label, (counts.get(label) ?? 0) + count);
    }
  } else if (row.metrics.failureCount) {
    counts.set(t("usage.otherReason"), row.metrics.failureCount);
  }
  return <span className="block min-w-32 whitespace-normal">
    {[...counts].sort((a, b) => b[1] - a[1])
      .map(([label, count]) => `${label} ${fmtInt(count, locale)}`).join(" · ") || "-"}
  </span>;
}
