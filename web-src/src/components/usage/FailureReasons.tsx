import { Fragment, useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import { OpenAccountService } from "@/components/providers/forms/useAccountRemoval";
import { useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { isArchivedFamily } from "@/server/providerRegistry";
import { isRetiredBundle } from "@/server/providers/bundles/bundleCard";
import type { UsageFilters, UsageOverview } from "@/types/usage";
import { getLocaleFromLanguage } from "./format";

export function FailureReasons({ overview, onRecords }: {
  overview: UsageOverview;
  onRecords: (filters: UsageFilters) => void;
}) {
  const { t, i18n } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const edit = useContext(OpenAccountService);
  const bundles = useProviderBundlesQuery().data;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);
  const { serviceFailures: rows, omittedServiceFailureCount, metrics } = overview;
  const others = ([
    ["stopped", metrics.stoppedCount],
    ["rejected", metrics.rejectedCount],
    ["unknown", metrics.unknownFailureCount],
  ] as const).filter(([, count]) => count > 0);
  return (
    <section className="space-y-3 rounded-md border bg-card p-4 text-sm">
      <h3 className="font-semibold">{t("usage.failureReasons")}</h3>
      {(expanded ? rows : rows.slice(0, 5)).map(row => {
        const bundle = bundles?.find(item => item.id === row.bundleId);
        return (
          <div key={`${row.bundleId}:${row.reason}`} className="flex flex-wrap items-center gap-x-4 gap-y-1">
            <div className="min-w-0 flex-[1_1_16rem] [overflow-wrap:anywhere]">
              <strong>{row.providerName || row.bundleId}</strong> · {t(`usage.serviceFailure.${row.reason}`)} · {t("usage.failureTimes", { count: row.count })}
            </div>
            <span className="text-xs text-muted-foreground">{t("usage.lastFailure")} {new Date(row.lastAtMs).toLocaleString(locale)}</span>
            <button type="button" className="text-primary hover:underline" onClick={() => onRecords({ bundleId: row.bundleId, failure: row.reason })}>{t("usage.viewRecords")}</button>
            {bundle && !isArchivedFamily(bundle.familyId) && !isRetiredBundle(bundle) && (
              <button type="button" className="text-primary hover:underline" onClick={() => edit(bundle)}>{t("usage.openService")}</button>
            )}
          </div>
        );
      })}
      {rows.length > 5 && (
        <button type="button" className="text-primary hover:underline" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {expanded ? t("usage.collapseReasons") : t("usage.moreReasons", { count: rows.length - 5 })}
        </button>
      )}
      {omittedServiceFailureCount > 0 && (
        <p className="text-xs text-muted-foreground">{t("usage.omittedFailures", { count: omittedServiceFailureCount })}</p>
      )}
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
