import type { RecentShareRequest } from "@/types/usage";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronUp } from "lucide-react";
import { formatRelativeTime } from "@/utils/providerQuotaUi";
import { useUsageRequests } from "@/lib/query/usage";
import { RequestLogRow } from "@/components/usage/RequestLogRow";
import { useRequestDetail } from "@/components/usage/RequestDetailPanel";
import { formatDurationMs, isFailedRequest, outcomeLabelKey, requestDurationMs, usageLabels } from "@/components/usage/format";
import { Card, CardContent } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";

const pageSize = 10;

// Mount only while expanded. Reopening always starts with a fresh first page.
function ExpandedLogs({ shareId, shareScoped }: { shareId: string; shareScoped?: boolean }) {
  const { t } = useTranslation();
  const { select, detail } = useRequestDetail();
  const [page, setPage] = useState(0);
  const [cursors, setCursors] = useState<Array<string | undefined>>([undefined]);
  const query = useUsageRequests({
    filters: { shareId },
    range: { preset: "7d" },
    cursor: cursors[page],
    limit: pageSize,
    refetchOnMount: "always",
    options: {
      refetchInterval: 10000,
    },
  });

  const next = () => {
    const cursor = query.data?.meta?.nextCursor;
    if (!cursor) return;
    setCursors(current => [...current.slice(0, page + 1), cursor]);
    setPage(page + 1);
  };
  const { data, isLoading, isError } = query;
  const logs = data?.data ?? [];
  const label = usageLabels(t, logs);
  const total = data?.meta?.total ?? 0;
  const totalPages = Math.max(1, Math.ceil(total / pageSize));
  const canGoPrev = page > 0;
  const canGoNext = Boolean(data?.meta?.nextCursor);
  const rangeLabel = useMemo(() => {
    if (total === 0) {
      return t("share.requestLogsRangeEmpty");
    }
    const start = page * pageSize + 1;
    const end = Math.min(total, start + logs.length - 1);
    return t("share.requestLogsRange", {
      start,
      end,
      total,
    });
  }, [logs.length, page, pageSize, t, total]);

  return (
    <>
      <Card className="border-border-default/70 bg-muted/10">
        <CardContent className="px-0 py-0">
          <Table className="block min-w-0 lg:table lg:table-fixed">
            <TableHeader className="sr-only lg:not-sr-only [&_th]:px-3 [&_th]:normal-case">
              <TableRow>
                <TableHead className="w-[18%]">{t("usage.time")}</TableHead>
                <TableHead className="w-[18%]">{t("usage.user")}</TableHead>
                <TableHead className="w-[20%]">{t("share.requestModel")}</TableHead>
                <TableHead className="w-[12%] text-right">{t("usage.tokens")}</TableHead>
                <TableHead className="w-[12%] text-right">{t("usage.endToEnd")}</TableHead>
                <TableHead>{t("usage.outcome")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody className="block lg:table-row-group">
              {!isLoading && logs.length ? logs.map(log => (
                <RequestLogRow key={log.requestId} row={log} service={label(log)} compact onSelect={shareScoped ? undefined : select} />
              )) : (
                <TableRow className="block lg:table-row">
                  <TableCell colSpan={6} className="block h-24 text-center text-muted-foreground lg:table-cell">
                    {t(isError ? "share.logsFailed" : isLoading ? "common.loading" : "share.requestLogsEmpty")}
                  </TableCell>
                </TableRow>
              )}
            </TableBody>
          </Table>
        </CardContent>
      </Card>
      <div className="flex flex-col gap-2 text-xs text-muted-foreground sm:flex-row sm:items-center sm:justify-between">
        <div>{data && rangeLabel}</div>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={isLoading || !canGoPrev}
            onClick={() => setPage(page - 1)}
          >
            {t("share.requestLogsPrev")}
          </Button>
          <div>
            {t("share.requestLogsPage", {
              page: page + 1,
              totalPages,
            })}
          </div>
          <Button
            variant="outline"
            size="sm"
            disabled={isLoading || !canGoNext}
            onClick={next}
          >
            {t("share.requestLogsNext")}
          </Button>
        </div>
      </div>
      {detail}
    </>
  );
}

export function ShareRequestLogTable({ shareId, shareScoped, recent }: {
  shareId: string;
  shareScoped?: boolean;
  recent?: RecentShareRequest[];
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const summary = useMemo(() => {
    const logs = recent;
    if (!logs?.length) {
      return null;
    }
    const success = logs.filter(log => log.outcome === "success").length;
    const failures = logs.filter(isFailedRequest);
    const latest = failures[0];
    const lastSettled = logs.find(log => log.outcome !== "pending");
    const times = logs.map(requestDurationMs).filter(ms => ms > 0);
    return {
      count: logs.length,
      success,
      failed: failures.length,
      latest: latest && {
        reason: outcomeLabelKey(latest),
        at: latest.startedAtMs,
        highlight: latest === lastSettled,
      },
      avg: formatDurationMs(times.length ? times.reduce((a, b) => a + b) / times.length : null),
    };
  }, [recent]);

  return (
    <section className="min-w-0 space-y-3 border-t pt-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
          <div className="text-sm font-medium">{t("share.requestLogs")}</div>
          {!expanded && summary ? (
            <div className="text-xs text-muted-foreground">
              {t("share.requestLogsSummary", summary)}
              {summary.latest && (
                <span className={summary.latest.highlight ? "text-red-700 dark:text-red-400" : "text-muted-foreground"}>
                  {" · "}{t("share.latestFailure", {
                    time: formatRelativeTime(summary.latest.at, Date.now(), t),
                    reason: t(summary.latest.reason, t("usage.failureClass.unknown")),
                  })}
                </span>
              )}
            </div>
          ) : null}
          {!expanded && !summary && recent ? (
            <div className="text-xs text-muted-foreground">
              {t("share.requestLogsEmpty")}
            </div>
          ) : null}
        </div>
        <Button
          variant="ghost"
          size="sm"
          aria-expanded={expanded}
          onClick={() => setExpanded((prev) => !prev)}
        >
          {expanded ? (
            <>
              <ChevronUp className="h-4 w-4" />
              {t("share.requestLogsCollapse")}
            </>
          ) : (
            <>
              <ChevronDown className="h-4 w-4" />
              {t("share.requestLogsExpand")}
            </>
          )}
        </Button>
      </div>
      {expanded && <ExpandedLogs shareId={shareId} shareScoped={shareScoped} />}
    </section>
  );
}
