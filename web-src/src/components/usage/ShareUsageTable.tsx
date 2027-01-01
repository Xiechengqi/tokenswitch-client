import { useState } from "react";
import { useTranslation } from "react-i18next";

import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import type { ShareUsage, UsageFilters } from "@/types/usage";
import { UsageRecord } from "./UsageRecord";
import { usageLabels, successRate, fmtInt, getLocaleFromLanguage } from "./format";
import type { ShareReport } from "./shareUsage";
import { TokenAmount } from "./TokenAmount";

interface ShareUsageTableProps {
  report: ShareReport;
  onRecords: (filters: UsageFilters) => void;
}

export function ShareUsageTable({ report, onRecords }: ShareUsageTableProps) {
  const { t, i18n } = useTranslation();
  const [byUser, setByUser] = useState(true);
  const { shares, people, isLoading, isError } = report;
  const label = usageLabels(t, shares.map(row => row.share));
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");

  function row(metrics: ShareReport["people"][number]["metrics"], share?: ShareUsage, email?: string, child = false) {
    const name = share && (!child || byUser) ? label(share) : undefined;
    const shareName = name && <>
      <div className="truncate font-medium" title={name.name}>{name.name}</div>
      {share?.shareSlug && share.shareSlug !== name.name && (
        <div className="truncate text-xs text-muted-foreground" title={share.shareSlug}>{share.shareSlug}</div>
      )}
      {name.shortId && <div className="font-mono text-xs text-muted-foreground">{name.shortId}</div>}
    </>;
    const user = email !== undefined && (!child || !byUser) && (
      <div className="truncate text-xs" title={email || undefined}>{email || t("usage.unrecordedUser")}</div>
    );
    return (
      <TableRow key={JSON.stringify([share?.shareId, email])} className={child ? undefined : "bg-muted/25"}>
        <TableCell className={child ? "pl-6 pr-2" : "px-2"}>
          {byUser ? <>{user}{shareName}</> : <>{shareName}{user}</>}
        </TableCell>
        <TableCell className="text-right tabular-nums"><TokenAmount value={metrics.processedTokens} locale={locale} /></TableCell>
        <TableCell className="text-right tabular-nums">{fmtInt(metrics.requestCount, locale)}</TableCell>
        <TableCell className="text-right tabular-nums">{successRate(metrics)}</TableCell>
        <TableCell className="text-right tabular-nums">
          <UsageRecord metrics={metrics} onRecords={email === "" ? undefined : onRecords} scope={{ shareId: share?.shareId, userEmail: email }} />
        </TableCell>
      </TableRow>
    );
  }

  return (
    <div className="space-y-2">
      <div className="inline-flex rounded-md bg-muted p-1 text-xs">
        {[true, false].map(value => (
          <button key={String(value)} type="button" aria-pressed={byUser === value} onClick={() => setByUser(value)}
            className="rounded px-3 py-1.5 text-muted-foreground aria-pressed:bg-card aria-pressed:text-foreground aria-pressed:shadow-sm">
            {t(value ? "usage.byUser" : "usage.byShare")}
          </button>
        ))}
      </div>
      <div className="overflow-x-auto rounded-md border bg-card">
        <Table className="min-w-0 table-fixed [&_th]:px-2 [&_th]:normal-case [&_td:not(:first-child)]:px-2 [&_td]:py-2">
          <TableHeader>
            <TableRow>
              <TableHead className="w-40 sm:w-auto">
                {t(byUser ? "usage.user" : "usage.share")} / {t(byUser ? "usage.share" : "usage.user")}
              </TableHead>
              <TableHead className="w-24 text-right">{t("usage.tokens")}</TableHead>
              <TableHead className="w-20 text-right">{t("usage.requests")}</TableHead>
              <TableHead className="w-20 text-right">{t("usage.successRate")}</TableHead>
              <TableHead className="w-32 text-right">{t("usage.usageCoverage")}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {isLoading || isError || !shares.length ? (
              <TableRow><TableCell colSpan={5} className="h-28 text-center text-muted-foreground">
                {t(isLoading ? "common.loading" : isError ? "usage.queryFailed" : "usage.noData")}
              </TableCell></TableRow>
            ) : byUser ? people.map(({ metrics, userEmail, shares: parts }) => [
              row(metrics, parts.length === 1 ? parts[0].share : undefined, userEmail),
              ...(parts.length > 1 ? parts.map(part => row(part.metrics, part.share, userEmail, true)) : []),
            ]) : shares.map(({ share, users }) => [
              row(share.metrics, share, users.length === 1 ? users[0].userEmail : undefined),
              ...(users.length > 1 ? users.map(user => row(user.metrics, share, user.userEmail, true)) : []),
            ])}
          </TableBody>
        </Table>
      </div>
    </div>
  );
}
