import { useState } from "react";
import { useTranslation } from "react-i18next";

import { useWorkspaceScope } from "@/lib/workspaceScope";
import type { UsageMetrics } from "@/types/usage";
import { fmtInt, getLocaleFromLanguage } from "./format";
import { usageRanking, type ShareReport } from "./shareUsage";
import { TokenAmount } from "./TokenAmount";

export function UsagePeople({ report, total, selected, onSelect }: {
  report: ShareReport;
  total: UsageMetrics;
  selected?: string;
  onSelect: (email?: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);
  const [expanded, setExpanded] = useState(false);
  const workspace = useWorkspaceScope();
  const owner = workspace.role === "owner" ? workspace.ownerEmail?.trim().toLowerCase() : undefined;
  const rows = usageRanking(report, total);
  if (!rows.length) return null;
  if (selected) return (
    <section className="flex flex-wrap items-center gap-2 text-sm [overflow-wrap:anywhere]">
      <h3 className="sr-only">{t("usage.people")}</h3>
      <span>{t("usage.onlyUser", { email: selected })}</span> ·
      <button type="button" className="text-primary underline underline-offset-4" onClick={() => onSelect()}>{t("usage.allPeople")}</button>
    </section>
  );
  if (owner && rows.length === 1 && rows[0].userEmail.toLowerCase() === owner) return null;

  const limit = 5;
  const people = rows.filter(row => row.userEmail);
  const top = new Set(people.slice(0, limit));
  const visible = expanded ? rows : rows.filter(row => !row.userEmail || top.has(row));
  const rowClass = "grid w-full grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 rounded px-2 py-2 text-left text-xs tabular-nums sm:grid-cols-[minmax(0,2fr)_minmax(3rem,1fr)_7rem_6rem_9rem]";
  return (
    <section className="min-w-0 rounded-md border bg-card p-2 sm:p-3">
      <h3 className="px-2 pb-1 text-sm font-semibold">{t("usage.people")}</h3>
      {visible.map(row => {
        const { userEmail, metrics } = row;
        const percent = total.processedTokens ? metrics.processedTokens / total.processedTokens * 100 : 0;
        const last = metrics.lastRequestAtMs ? new Date(metrics.lastRequestAtMs) : null;
        const content = <>
          <span className="flex min-w-0 items-center font-medium sm:text-sm">
            <span className="truncate" title={userEmail || undefined}>{userEmail || t("usage.unrecordedUser")}</span>
            {owner && userEmail.toLowerCase() === owner && <span className="ml-1 shrink-0 text-xs text-muted-foreground">{t("usage.yourself")}</span>}
          </span>
          <span className="h-1.5 overflow-hidden rounded-full bg-muted max-sm:col-span-2 max-sm:row-start-3" aria-hidden>
            <span className="block h-full rounded-full bg-[hsl(var(--primary-text))]" style={{ width: percent + "%" }} />
          </span>
          <span className="text-right font-semibold"><TokenAmount value={metrics.processedTokens} locale={locale} /> {t("usage.tokens")}</span>
          <span className="text-right text-muted-foreground max-sm:col-start-2 max-sm:row-start-2">{t("usage.personRequests", { count: metrics.requestCount, value: fmtInt(metrics.requestCount, locale) })}</span>
          <span className="text-muted-foreground max-sm:col-start-1 max-sm:row-start-2 sm:text-right">
            {last ? <time dateTime={last.toISOString()} title={t("usage.filterValue", { label: t("usage.lastUse"), value: last.toLocaleString(locale) })}>
              <span className="sr-only">{t("usage.lastUse")} </span>
              {last.toLocaleString(locale, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" })}
            </time> : "-"}
          </span>
        </>;
        return userEmail
          ? <button key={userEmail} type="button" className={rowClass + " hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"} onClick={() => onSelect(userEmail)}>{content}</button>
          : <div key="" className={rowClass}>{content}</div>;
      })}
      {people.length > limit && <button className="px-2 py-1 text-sm text-primary hover:underline" type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
        {expanded ? t("usage.collapseReasons") : t("usage.morePeople", { count: people.length - limit })}
      </button>}
    </section>
  );
}
