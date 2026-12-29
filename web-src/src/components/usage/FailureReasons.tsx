import { Fragment, useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import { OpenAccountService } from "@/components/providers/forms/useAccountRemoval";
import { useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { isArchivedFamily } from "@/server/providerRegistry";
import { isRetiredBundle } from "@/server/providers/bundles/bundleCard";
import { useSharesQuery } from "@/lib/query/share";
import { type UsageFilters, type UsageOverview } from "@/types/usage";
import { getLocaleFromLanguage } from "./format";

export function FailureReasons({ overview, onRecords }: {
  overview: UsageOverview;
  onRecords: (filters: UsageFilters) => void;
}) {
  const { t, i18n } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [blocksExpanded, setBlocksExpanded] = useState(false);
  const edit = useContext(OpenAccountService);
  const bundles = useProviderBundlesQuery().data;
  const shares = useSharesQuery().data;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);
  const { serviceFailures: rows, omittedServiceFailureCount, blockedCallers = [], omittedBlockedCallerCount = 0, metrics } = overview;
  const others = ([
    ["stopped", metrics.stoppedCount],
    ["blocked", metrics.blockedCount],
    ["rejected", metrics.rejectedCount],
    ["unknown", metrics.unknownFailureCount],
  ] as const).filter(([, count]) => count > 0);
  function actions(lastAtMs: number, filters: UsageFilters, bundleId?: string) {
    const bundle = bundles?.find(item => item.id === bundleId);
    return <>
      <span className="text-xs text-muted-foreground">{t("usage.lastFailure")} {new Date(lastAtMs).toLocaleString(locale)}</span>
      <button type="button" className="text-primary hover:underline" onClick={() => onRecords(filters)}>{t("usage.viewRecords")}</button>
      {bundle && !isArchivedFamily(bundle.familyId) && !isRetiredBundle(bundle) && (
        <button type="button" className="text-primary hover:underline" onClick={() => edit(bundle)}>{t("usage.openService")}</button>
      )}
    </>;
  }
  function more(total: number, open: boolean, setOpen: (open: boolean) => void) {
    return total > 5 && (
      <button type="button" className="text-primary hover:underline" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? t("usage.collapseReasons") : t("usage.moreReasons", { count: total - 5 })}
      </button>
    );
  }
  return (
    <section className="space-y-3 rounded-md border bg-card p-4 text-sm">
      <h3 className="font-semibold">{t("usage.failureReasons")}</h3>
      {(expanded ? rows : rows.slice(0, 5)).map(row => (
        <div key={`${row.bundleId}:${row.reason}`} className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <div className="min-w-0 flex-[1_1_16rem] [overflow-wrap:anywhere]">
            <strong>{row.providerName || row.bundleId}</strong> · {t(`usage.serviceFailure.${row.reason}`)} · {t("usage.failureTimes", { count: row.count })}
          </div>
          {actions(row.lastAtMs, { bundleId: row.bundleId, failure: row.reason }, row.bundleId)}
        </div>
      ))}
      {more(rows.length, expanded, setExpanded)}
      {omittedServiceFailureCount > 0 && (
        <p className="text-xs text-muted-foreground">{t("usage.omittedFailures", { count: omittedServiceFailureCount })}</p>
      )}
      {blockedCallers.length > 0 && <h4 className="font-medium">{t("usage.failureClass.blocked")}</h4>}
      {(blocksExpanded ? blockedCallers : blockedCallers.slice(0, 5)).map(({ shareId, shareName, userEmail, reason, active, count, lastAtMs }) => {
        const share = shares?.find(item => item.id === shareId);
        const ids = Object.values(share?.bindings ?? {});
        const bundle = bundles?.find(item => ids.includes(item.id));
        return (
          <div key={`${shareId}:${reason}:${userEmail}`} className="flex flex-wrap items-center gap-x-4 gap-y-1">
            <div className="min-w-0 flex-[1_1_16rem] [overflow-wrap:anywhere]">
              <strong>{shareName || shareId}</strong> · {t(`usage.blockReason.${reason}`)} · {userEmail} · {t("usage.blockTimes", { count })}
              {active === false && <span className="ml-2 text-xs text-muted-foreground">{t("usage.blockResolved")}</span>}
            </div>
            {actions(lastAtMs, { shareId, userEmail, failure: reason }, bundle?.id)}
          </div>
        );
      })}
      {more(blockedCallers.length, blocksExpanded, setBlocksExpanded)}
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
