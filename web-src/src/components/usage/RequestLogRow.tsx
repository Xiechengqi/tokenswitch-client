import { useTranslation } from "react-i18next";
import { ProviderIcon } from "@/components/ProviderIcon";
import { TableCell, TableRow } from "@/components/ui/table";
import { cn } from "@/lib/utils";
import { hasObservedUsage, requestProcessedTokens, type UsageApp, type UsageRequest } from "@/types/usage";
import { disabledTools, requestTokenAmount, formatDurationMs, getLocaleFromLanguage, outcomeLabelKey, requestDurationMs, usageModel, type UsageLabel } from "./format";

const APP_ICONS: Record<UsageApp, string> = { claude: "claude", codex: "openai", gemini: "gemini" };

export function RequestOutcome({ row, showStatus = true }: { row: UsageRequest; showStatus?: boolean }) {
  const { t } = useTranslation();
  const reason = row.shareBlock?.reason === "capability_disabled"
    ? row.shareBlock.operations?.length ? t("usage.toolDisabled", { tool: disabledTools(t, row.shareBlock.operations) }) : t("usage.builtInDisabled")
    : t(outcomeLabelKey(row), t("usage.failureClass.unknown"));
  const limit = row.shareBlock?.limit;
  const color = row.outcome === "success" ? "text-emerald-700 dark:text-emerald-400"
    : row.outcome === "pending" ? "text-amber-700 dark:text-amber-400" : "text-red-700 dark:text-red-400";
  return (
    <span className={color}>
      {limit == null ? reason : t("usage.resultWithLimit", { reason, limit })}
      {showStatus && row.statusCode > 0 && <span className="whitespace-nowrap text-xs text-muted-foreground"> ({row.statusCode})</span>}
    </span>
  );
}

export function RequestLogRow({ row, service, compact = false, onSelect }: {
  row: UsageRequest;
  service: UsageLabel;
  compact?: boolean;
  onSelect?: (requestId: string, trigger: HTMLTableRowElement) => void;
}) {
  const { t, i18n } = useTranslation();
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);
  const started = new Date(row.startedAtMs);
  const time = started.toLocaleString(locale);
  const model = row.shareBlock?.reason === "model_not_allowed"
    ? row.requestedModel || t("usage.modelUnrecorded")
    : usageModel(t, row.actualModel || row.requestedModel || row.model);
  const user = row.userEmail || (!compact && row.accountDisplay !== row.accountRef && row.accountDisplay) || "-";
  const showTokens = hasObservedUsage(row) || row.usageEstimated;
  const tokens = showTokens ? requestTokenAmount(t, requestProcessedTokens(row), locale, row.usageEstimated)
    : row.outcome === "success" && row.usageState ? t(`usage.usageState.${row.usageState}`, "-") : "-";
  const separator = <span aria-hidden className="shrink-0 px-1">·</span>;
  const duration = formatDurationMs(requestDurationMs(row));

  return (
    <TableRow
      className={cn(
        compact && "grid grid-cols-2 items-center gap-x-3 gap-y-1 px-3 py-3 text-xs [overflow-wrap:anywhere] lg:table-row lg:p-0 [&>td]:h-auto [&>td]:min-w-0 [&>td]:p-0 max-lg:[&>td]:border-0 lg:[&>td]:px-3 lg:[&>td]:py-3",
        !compact && "max-sm:grid max-sm:grid-cols-[auto_minmax(0,1fr)] max-sm:items-center max-sm:gap-x-2 max-sm:gap-y-1 max-sm:px-2 max-sm:py-3 max-sm:text-xs max-sm:[overflow-wrap:anywhere] max-sm:[&>td]:min-w-0 max-sm:[&>td]:h-auto max-sm:[&>td]:border-0 max-sm:[&>td]:p-0",
        onSelect && "cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring",
      )}
      tabIndex={onSelect && 0}
      aria-label={onSelect && t("usage.viewRequest", { time })}
      aria-haspopup={onSelect && "dialog"}
      onClick={event => onSelect?.(row.requestId, event.currentTarget)}
      onKeyDown={event => {
        if (onSelect && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          onSelect(row.requestId, event.currentTarget);
        }
      }}
    >
      <TableCell className={cn("text-xs", !compact && "whitespace-nowrap")}>
        {compact ? time : <>
          <span className="max-sm:hidden">{time}</span>
          <span className="sm:hidden" title={time}>
            {started.toLocaleString(locale, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false })}
          </span>
        </>}
      </TableCell>
      {!compact && <>
        <TableCell className="max-sm:hidden"><span className="flex items-center gap-2"><ProviderIcon icon={APP_ICONS[row.app]} name={row.app} size={17} /><span className="text-xs">{t(`usage.appFilter.${row.app}`, row.app)}</span></span></TableCell>
        <TableCell className="max-w-[210px] max-sm:hidden">
          <div className="truncate text-sm" title={service.name}>{service.name}</div>
          {service.shortId && <div className="font-mono text-[11px] text-muted-foreground">{service.shortId}</div>}
        </TableCell>
      </>}
      {compact && <TableCell className="truncate" title={user}>{user}</TableCell>}
      <TableCell className={cn("font-mono text-xs", !compact && "max-w-[220px] truncate max-sm:hidden")} title={model}>
        <div className="truncate">{model}</div>
        {compact && onSelect && <div className="truncate font-sans text-muted-foreground" title={service.text}>{service.text}</div>}
      </TableCell>
      {!compact && (
        <TableCell className="max-sm:col-span-2 max-sm:row-start-2 max-sm:flex max-sm:items-center sm:max-w-[180px] sm:truncate">
          <span className="min-w-8 max-w-max flex-1 truncate font-mono text-xs" title={user}>{user}</span>
          <span className="flex min-w-0 items-center sm:hidden">
            {separator}<span className="truncate" title={service.name}>{service.name}</span>
            {separator}<span className="truncate font-mono" title={model}>{model}</span>
          </span>
          <span className="ml-auto max-w-[40%] shrink-0 pl-2 text-right tabular-nums sm:hidden">
            {tokens}{showTokens && <> {t("usage.tokens")}</>}
          </span>
        </TableCell>
      )}
      <TableCell className={cn("tabular-nums lg:text-right", !compact && "max-sm:hidden")}>
        {compact && <span className="text-muted-foreground lg:hidden">{t("usage.tokens")} </span>}{tokens}
      </TableCell>
      <TableCell className={cn("tabular-nums lg:text-right", !compact && "max-sm:hidden")}>
        {compact && <span className="text-muted-foreground lg:hidden">{t("usage.endToEnd")} </span>}{duration}
      </TableCell>
      {!compact && <TableCell className="text-right tabular-nums max-sm:hidden">{row.attemptCount}</TableCell>}
      <TableCell className={compact ? "col-start-2 row-start-1 font-medium" : "max-sm:col-start-2 max-sm:row-start-1 max-sm:text-right sm:whitespace-nowrap"}><RequestOutcome row={row} /></TableCell>
    </TableRow>
  );
}
