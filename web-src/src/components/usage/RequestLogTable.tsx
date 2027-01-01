import { useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { useTranslation } from "react-i18next";

import { usageLabels } from "./format";
import { RequestLogRow } from "./RequestLogRow";
import { useRequestDetail } from "./RequestDetailPanel";
import { Button } from "@/components/ui/button";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { useUsageRequests } from "@/lib/query/usage";
import type { UsageFilters, UsageRangeSelection } from "@/types/usage";

interface RequestLogTableProps {
  range: UsageRangeSelection;
  filters: UsageFilters;
  refreshIntervalMs: number;
}

export function RequestLogTable({ range, filters, refreshIntervalMs }: RequestLogTableProps) {
  const { t } = useTranslation();
  const { select, detail } = useRequestDetail();
  const [page, setPage] = useState(0);
  const [cursors, setCursors] = useState<Array<string | undefined>>([undefined]);
  const cursor = cursors[page];
  const response = useUsageRequests({
    range,
    filters,
    cursor,
    limit: 50,
    options: { refetchInterval: refreshIntervalMs || false },
  });
  const rows = response.data?.data ?? [];
  const label = usageLabels(t, rows);
  const meta = response.data?.meta;

  const nextPage = () => {
    const nextCursor = meta?.nextCursor || undefined;
    if (!nextCursor) return;
    setCursors((current) => [...current.slice(0, page + 1), nextCursor]);
    setPage((current) => current + 1);
  };

  return (
    <div className="space-y-3">
      <div className="overflow-x-auto rounded-md border bg-card">
        <Table className="max-sm:block max-sm:min-w-0">
          <TableHeader className="max-sm:sr-only [&_th]:normal-case">
            <TableRow>
              <TableHead>{t("usage.time", "时间")}</TableHead>
              <TableHead>{t("usage.surface", "应用接口")}</TableHead>
              <TableHead>{t("usage.providerBundle", "服务")}</TableHead>
              <TableHead>{t("usage.actualModel", "实际使用的模型")}</TableHead>
              <TableHead>{t("usage.user", "用户")}</TableHead>
              <TableHead className="text-right">{t("usage.tokens", "Tokens")}</TableHead>
              <TableHead className="text-right">{t("usage.endToEnd", "耗时")}</TableHead>
              <TableHead className="text-right">{t("usage.attempts", "尝试")}</TableHead>
              <TableHead>{t("usage.outcome", "结果")}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody className="max-sm:block">
            {response.isLoading ? (
              <TableRow><TableCell colSpan={9} className="h-28 text-center text-muted-foreground">{t("common.loading", "加载中")}</TableCell></TableRow>
            ) : response.isError ? (
              <TableRow><TableCell colSpan={9} className="h-28 text-center text-muted-foreground">{t("usage.queryFailed", "读取失败")}</TableCell></TableRow>
            ) : rows.length === 0 ? (
              <TableRow><TableCell colSpan={9} className="h-28 text-center text-muted-foreground">{t("usage.noData", "暂无数据")}</TableCell></TableRow>
            ) : rows.map(row => (
              <RequestLogRow key={row.requestId} row={row} service={label(row)} onSelect={select} />
            ))}
          </TableBody>
        </Table>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 text-sm text-muted-foreground">
        <span>{t("usage.totalRecords", { total: meta?.total ?? 0, defaultValue: "共 {{total}} 条" })}</span>
        <div className="flex items-center gap-2">
          <Button type="button" size="icon" variant="outline" title={t("common.previous", "上一页")} disabled={page === 0} onClick={() => setPage((current) => Math.max(0, current - 1))}><ChevronLeft className="h-4 w-4" /></Button>
          <span className="min-w-12 text-center tabular-nums">{page + 1}</span>
          <Button type="button" size="icon" variant="outline" title={t("common.next", "下一页")} disabled={!meta?.nextCursor} onClick={nextPage}><ChevronRight className="h-4 w-4" /></Button>
        </div>
      </div>
      {detail}
    </div>
  );
}
