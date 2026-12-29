import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronUp } from "lucide-react";
import { useUsageRequests } from "@/lib/query/usage";
import { hasObservedUsage, requestProcessedTokens, usageToken } from "@/types/usage";
import { formatUtcDateTime } from "@/utils/shareUtils";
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

// Each card is keyed by share ID. Keep the first page when browsing older requests.
export function useShareRequestLogs(shareId: string) {
  const [page, setPage] = useState(0);
  const [cursors, setCursors] = useState<Array<string | undefined>>([undefined]);
  const query = useUsageRequests({
    filters: { shareId },
    range: { preset: "7d" },
    cursor: cursors[page],
    limit: pageSize,
    options: {
      refetchInterval: 10000,
      refetchIntervalInBackground: true,
    },
  });

  const [recent, setRecent] = useState<typeof query.data>();
  const first = page ? recent : query.isSuccess ? query.data : undefined;
  const next = () => {
    const cursor = query.data?.meta?.nextCursor;
    if (!cursor) return;
    if (!page) setRecent(first);
    setCursors(current => [...current.slice(0, page + 1), cursor]);
    setPage(page + 1);
  };
  return { query, page, first, next, prev: () => setPage(Math.max(0, page - 1)) };
}

export function ShareRequestLogTable({ history }: { history: ReturnType<typeof useShareRequestLogs> }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const { page, first, query: { data, isLoading, isError } } = history;
  const logs = data?.data ?? [];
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

  const summary = useMemo(() => {
    const logs = first?.data;
    if (!logs?.length) {
      return null;
    }
    const success = logs.filter(
      (log) => log.statusCode >= 200 && log.statusCode < 400,
    ).length;
    const failed = logs.length - success;
    const avgLatency =
      logs.reduce((sum, log) => sum + log.endToEndDurationMs, 0) / logs.length;
    return {
      count: logs.length,
      success,
      failed,
      avg: Math.round(avgLatency),
    };
  }, [first]);

  return (
    <section className="min-w-0 space-y-3 border-t pt-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
          <div className="text-sm font-medium">{t("share.requestLogs")}</div>
          {!expanded && summary ? (
            <div className="text-xs text-muted-foreground">
              {t("share.requestLogsSummary", summary)}
            </div>
          ) : null}
          {!expanded && !summary && first ? (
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
      {expanded ? (
        <>
          <Card className="border-border-default/70 bg-muted/10">
            <CardContent className="px-0 py-0">
              <Table className="min-w-max">
                <TableHeader>
                  <TableRow>
                    <TableHead>{t("share.requestTime")}</TableHead>
                    <TableHead>{t("share.requestUser")}</TableHead>
                    <TableHead>{t("share.requestModel")}</TableHead>
                    <TableHead>{t("share.requestInput")}</TableHead>
                    <TableHead>{t("share.requestOutput")}</TableHead>
                    <TableHead>{t("share.requestCacheRead")}</TableHead>
                    <TableHead>{t("share.requestCacheCreate")}</TableHead>
                    <TableHead>{t("share.requestTotal")}</TableHead>
                    <TableHead>{t("share.requestStatus")}</TableHead>
                    <TableHead>{t("share.requestLatency")}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {isLoading ? (
                    <TableRow>
                      <TableCell
                        colSpan={10}
                        className="h-24 text-center text-muted-foreground"
                      >
                        {t("common.loading")}
                      </TableCell>
                    </TableRow>
                  ) : logs.length ? (
                    logs.map((log) => {
                      const usageObserved = hasObservedUsage(log);
                      const usageStateLabel = t(
                        `usage.usageState.${log.usageState || "observed"}`,
                        { defaultValue: log.usageState || "observed" },
                      );
                      const requestedEffort = log.requestedReasoningEffort;
                      const effectiveEffort = log.effectiveReasoningEffort;
                      const reasoningPath =
                        requestedEffort &&
                        effectiveEffort &&
                        requestedEffort !== effectiveEffort
                          ? `${requestedEffort} → ${effectiveEffort}`
                          : requestedEffort || effectiveEffort;
                      const clientTier = log.clientServiceTier;
                      const effectiveTier = log.effectiveServiceTier;
                      const tierPath =
                        clientTier &&
                        effectiveTier &&
                        clientTier !== effectiveTier
                          ? `${clientTier} → ${effectiveTier}`
                          : effectiveTier || clientTier;
                      const fastDecision = log.serviceTierDecision
                        ? t(
                            `usage.serviceTierDecision.${log.serviceTierDecision}`,
                            {
                              defaultValue: log.serviceTierDecision,
                            },
                          )
                        : null;
                      return (
                        <TableRow key={log.requestId}>
                          <TableCell className="whitespace-nowrap">
                            {formatUtcDateTime(log.startedAtMs)}
                          </TableCell>
                          <TableCell className="max-w-48 truncate">
                            {log.userEmail || "-"}
                          </TableCell>
                          <TableCell>
                            <div className="font-medium">
                              {log.requestAgent || log.app} ·{" "}
                              {log.actualModel || log.model || "-"}
                            </div>
                            <div className="text-xs text-muted-foreground">
                              {log.requestedModel || log.model || "-"}
                            </div>
                            {(reasoningPath || fastDecision) && (
                              <div className="mt-1 text-[10px] text-muted-foreground">
                                {reasoningPath && (
                                  <div>
                                    {t("usage.reasoningEffortShort")}:{" "}
                                    {reasoningPath}
                                  </div>
                                )}
                                {fastDecision && (
                                  <div>
                                    {t("usage.fastModeShort")}: {fastDecision}
                                    {tierPath ? ` (${tierPath})` : ""}
                                  </div>
                                )}
                              </div>
                            )}
                          </TableCell>
                          <TableCell title={log.streamStatus || undefined}>
                            {usageObserved ? usageToken(log.inputTokens) : usageStateLabel}
                          </TableCell>
                          <TableCell>
                            {usageObserved ? usageToken(log.outputTokens) : "-"}
                          </TableCell>
                          <TableCell>
                            {usageObserved ? usageToken(log.cacheReadTokens) : "-"}
                          </TableCell>
                          <TableCell>
                            {usageObserved ? usageToken(log.cacheCreationTokens) : "-"}
                          </TableCell>
                          <TableCell>
                            {usageObserved
                              ? requestProcessedTokens(log)
                              : "-"}
                          </TableCell>
                          <TableCell>{log.shareBlock && `${t(`usage.blockReason.${log.shareBlock.reason}`)} `}{log.statusCode}</TableCell>
                          <TableCell>{log.endToEndDurationMs} ms</TableCell>
                        </TableRow>
                      );
                    })
                  ) : (
                    <TableRow>
                      <TableCell
                        colSpan={10}
                        className="h-24 text-center text-muted-foreground"
                      >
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
                onClick={history.prev}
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
                onClick={history.next}
              >
                {t("share.requestLogsNext")}
              </Button>
            </div>
          </div>
        </>
      ) : null}
    </section>
  );
}
