import { Fragment, useState } from "react";
import { useTranslation } from "react-i18next";
import { useFailureServices } from "./useFailureServices";
import { type BlockedCaller, type UsageFilters, type UsageOverview } from "@/types/usage";
import { disabledTools, blockedModels, usageLabels, getLocaleFromLanguage } from "./format";

export function FailureReasons({ overview, onRecords }: {
  overview: UsageOverview;
  onRecords: (filters: UsageFilters) => void;
}) {
  const { t, i18n } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [blocksExpanded, setBlocksExpanded] = useState(false);
  const { edit, serviceFor, canEditTools } = useFailureServices();
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);
  const { serviceFailures: rows, omittedServiceFailureCount, blockedCallers = [], omittedBlockedCallerCount = 0, metrics } = overview;
  const serviceLabel = usageLabels(t, rows);
  const shareLabel = usageLabels(t, blockedCallers);
  const others = ([
    ["stopped", metrics.stoppedCount],
    ["blocked", metrics.blockedCount],
    ["rejected", metrics.rejectedCount],
    ["unknown", metrics.unknownFailureCount],
  ] as const).filter(([, count]) => count > 0);
  function actions(lastAtMs: number, filters: UsageFilters, caller?: BlockedCaller) {
    const app = caller?.reason === "model_not_allowed" || caller?.reason === "capability_disabled" ? caller.app : undefined;
    const tools = caller?.reason === "capability_disabled";
    const target = tools && caller.operation ? { email: caller.userEmail, operation: caller.operation } : undefined;
    const bundle = serviceFor({ ...filters, app });
    return <>
      <span className="text-xs text-muted-foreground">{t("usage.lastFailure")} {new Date(lastAtMs).toLocaleString(locale)}</span>
      <button type="button" className="text-primary hover:underline" onClick={() => onRecords(filters)}>{t("usage.viewRecords")}</button>
      {bundle && (!tools || canEditTools(caller.shareId, caller.userEmail)) && (
        <button type="button" className="text-primary hover:underline" onClick={() => edit(bundle, filters.failure === "model_not_allowed" ? "model" : target)}>{t(tools ? "usage.openTool" : "usage.openService")}</button>
      )}
    </>;
  }
  function more(total: number, limit: number, open: boolean, setOpen: (open: boolean) => void) {
    return total > limit && (
      <button type="button" className="text-primary hover:underline" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? t("usage.collapseReasons") : t("usage.moreReasons", { count: total - limit })}
      </button>
    );
  }
  return (
    <section className="space-y-3 rounded-md border bg-card p-4 text-sm">
      <h3 className="font-semibold">{t("usage.failureReasons")}</h3>
      {(expanded ? rows : rows.slice(0, 3)).map(row => (
        <div key={`${row.bundleId}:${row.reason}`} className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <div className="min-w-0 flex-[1_1_16rem] [overflow-wrap:anywhere]">
            <strong>{serviceLabel(row).text}</strong> · {t(`usage.serviceFailure.${row.reason}`, t("usage.otherReason"))} · {t("usage.failureTimes", { count: row.count })}
          </div>
          {actions(row.lastAtMs, { bundleId: row.bundleId, failure: row.reason })}
        </div>
      ))}
      {more(rows.length, 3, expanded, setExpanded)}
      {omittedServiceFailureCount > 0 && (
        <p className="text-xs text-muted-foreground">{t("usage.omittedFailures", { count: omittedServiceFailureCount })}</p>
      )}
      {blockedCallers.length > 0 && <h4 className="font-medium">{t("usage.failureClass.blocked")}</h4>}
      {(blocksExpanded ? blockedCallers : blockedCallers.slice(0, 5)).map(caller => {
        const { shareId, shareName, userEmail, reason, active, count, lastAtMs } = caller;
        return (
          <div key={`${shareId}:${reason}:${userEmail}:${caller.operation ?? ""}`} className="flex flex-wrap items-center gap-x-4 gap-y-1">
            <div className="min-w-0 flex-[1_1_16rem] [overflow-wrap:anywhere]">
              <strong>{shareLabel({ shareId, shareName }).text}</strong> · {reason === "capability_disabled"
                ? caller.operation ? t("usage.toolDisabled", { tool: disabledTools(t, [caller.operation]) }) : t("usage.builtInDisabled")
                : t(`usage.blockReason.${reason}`, t("usage.otherReason"))} · {userEmail}
              {reason === "model_not_allowed" && <> · {blockedModels(t, caller)}</>} · {t("usage.blockTimes", { count })}
              {active === false && <span className="ml-2 text-xs text-muted-foreground">{t("usage.blockResolved")}</span>}
            </div>
            {actions(lastAtMs, { shareId, userEmail, failure: reason }, caller)}
          </div>
        );
      })}
      {more(blockedCallers.length, 5, blocksExpanded, setBlocksExpanded)}
      {omittedBlockedCallerCount > 0 && <p className="text-xs text-muted-foreground">{t("usage.omittedBlocks", { count: omittedBlockedCallerCount })}</p>}
      <div className="flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
        {others.map(([failure, count], index) => (
          <Fragment key={failure}>
            {index > 0 && <span>·</span>}
            <button type="button" className="hover:underline" onClick={() => onRecords({ failure })}>
              {t(`usage.failureClass.${failure}`)} {count}
            </button>
          </Fragment>
        ))}
      </div>
    </section>
  );
}
