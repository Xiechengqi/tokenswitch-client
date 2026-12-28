import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { shareApi, type AccountQuotaCycle, type AccountResetPreview, type ShareCounterReview } from "@/lib/api/share";
import { isTenantWindow } from "@/lib/embeddedAuth";
import {
  accountCycleEnded,
  accountResetBasisKey,
  accountResetBucketKey,
  accountResetReasonKey,
  accountResetStatusKey,
  effectiveAccountResetCapability,
  formatAccountResetTime,
  isKnownAccountResetReason,
  quotaLedgerDisplay,
} from "@/lib/share-account-reset";
import { cn } from "@/lib/utils";
import { DetailPopover } from "@/server/providers/bundles/DetailPopover";

const DOT: Record<string, string> = {
  ready: "bg-success",
  initializing: "bg-muted-foreground/50",
  stale: "bg-warning",
  needsReconcile: "bg-warning",
  error: "bg-danger",
};

/**
 * One line for the Account reset period: its state in words, the current
 * cycle in local time, and the evidence (basis, last observation, caveat,
 * original code) behind ⓘ. Visible wherever the provider supports this period.
 */
export function ShareAccountResetStatus({ preview, cycle, saveFirst, loadFailed, onRetry, onRecheck, checking, allowReview, className }: {
  preview?: AccountResetPreview;
  cycle?: AccountQuotaCycle;
  saveFirst?: boolean;
  loadFailed?: boolean;
  onRetry?: () => void;
  onRecheck?: () => void;
  checking?: boolean;
  allowReview?: boolean;
  className?: string;
}) {
  const { t, i18n } = useTranslation();
  const p = "share.userLimit.accountReset.";
  const label = t(p + "label");
  if (saveFirst) {
    return <p className={cn("text-xs text-muted-foreground", className)}>{label} · {t(p + "saveFirst")}</p>;
  }
  const shownCycle = preview?.accountQuotaCycle ?? cycle;
  const diagnostics = preview?.diagnostics;
  const recovery = loadFailed ? undefined : diagnostics?.recovery;
  const incident = recovery?.count === 1 ? recovery : undefined;
  const check = incident?.checkReason;
  const checkKnown = check && ["valueEvidence", "usageConflict", "terminalPending", "verification"].includes(check);
  const request = incident?.requestRef;
  const reference = request && /^request_[0-9a-f]{16}$/.test(request) && !isTenantWindow() ? request : null;
  const blocked = recovery?.blockedUserCount;
  const canPreview = reference && incident?.offlinePreview && incident.ownerBlocked
    && incident.cause === "write" && check === "valueEvidence";
  const health = loadFailed ? undefined : preview?.ledgerHealth;
  const ledger = quotaLedgerDisplay(health, diagnostics?.capacityLimited);
  const format = (n: number) => n.toLocaleString(i18n.language, { maximumFractionDigits: 1 });
  const mib = (bytes: number) => format(bytes / 1048576);
  const capability = preview?.accountResetCapability;
  const state = effectiveAccountResetCapability(capability && diagnostics?.cycleSyncStatus
    ? { ...capability, syncStatus: diagnostics.cycleSyncStatus, reason: diagnostics.cycleReason }
    : capability, shownCycle);
  const legacyLedger = state?.reason === "QUOTA_LEDGER_UNAVAILABLE";
  const cycleLabel = () => {
    if (loadFailed) return t(p + "loadFailed");
    if (legacyLedger) return t(p + (shownCycle ? "lastKnown" : "cycleUnknown"));
    if (diagnostics?.cycleSyncStatus && state?.syncStatus === "ready") return t(p + "cycleConfirmed");
    if (diagnostics?.cycleSyncStatus && state?.syncStatus === "initializing") return t(p + "cycleWaiting");
    return state ? t(accountResetStatusKey(state.syncStatus)) : t(p + "loading");
  };
  const cause = incident?.cause;
  const causeKnown = cause && ["store", "write", "conflict", "provenance", "counters", "projection", "conversion", "integrity"].includes(cause);
  const manualOnly = recovery?.count === 1 && ["store", "integrity", "provenance"].includes(cause ?? "");
  const historyGap = !diagnostics?.ledgerError && capability?.reason === "QUOTA_HISTORY_INCOMPLETE"
    && !diagnostics?.pendingRequests && diagnostics?.coverageFromMs == null;
  const reasonKey = legacyLedger || (ledger?.level === "limited" && state?.reason === "QUOTA_LEDGER_CAPACITY_LIMIT") ? undefined : accountResetReasonKey(state?.reason);
  const rawReason = state?.reason && !isKnownAccountResetReason(state.reason) ? state.reason : undefined;
  const observed = diagnostics ? diagnostics.lastObservedAtMs : shownCycle?.observedAtMs;
  const ended = accountCycleEnded(shownCycle);
  const time = (ms: number | null | undefined) => formatAccountResetTime(ms, i18n.language);
  return <div className={cn("space-y-0.5 text-xs text-muted-foreground", className)}>
    <div className="flex flex-wrap items-center gap-x-1.5" role="status">
      <span aria-hidden="true" className={cn("h-1.5 w-1.5 rounded-full", DOT[state?.syncStatus ?? ""] ?? "bg-muted-foreground/50")} />
      <span className="font-medium text-foreground">{label}</span>
      <span>· {cycleLabel()}</span>
      {reasonKey ? <span>· {t(reasonKey)}</span> : null}
      <DetailPopover label={t(p + "details")} contentClassName="z-[140]">
        {shownCycle ? <>
          <p>{t(accountResetBucketKey(shownCycle.bucketId))}</p>
          <p>{t(p + "basisLine", { basis: t(accountResetBasisKey(shownCycle.basis)) })}</p>
          {observed != null && <p>{t(p + "observedLine", { time: time(observed) })}</p>}
        </> : null}
        <p className="text-muted-foreground">{t(p + "caveat")}</p>
        {rawReason ? <p className="break-all font-mono text-muted-foreground">{t(p + "code", { code: rawReason })}</p> : null}
        {causeKnown && !manualOnly && <p>{t(p + "cause." + cause)}</p>}
        {recovery?.firstAtMs != null && <p>{t(p + "checkDetails", { time: time(recovery.firstAtMs), attempts: recovery.attempts ?? 0 })}</p>}
        {recovery?.lastAtMs != null && !!recovery.attempts && <p>{t(p + "lastCheck", { time: time(recovery.lastAtMs) })}</p>}
        {reference && <p className="select-all break-all font-mono">{reference}</p>}
        {canPreview && <div className="space-y-1 border-t border-input pt-2">
          <p>{t(p + "previewCommand")}</p>
          <code className="block select-all break-all">tokenswitch-client config repair-share-usage --request-ref {reference}</code>
        </div>}
        {recovery?.nextRetryAtMs != null && <p>{t(p + "nextCheck", { time: time(recovery.nextRetryAtMs) })}</p>}
        {ledger && health && <div className="space-y-1 border-t border-input pt-2 tabular-nums">
          <p>{t(p + "ledgerOnline", { count: format(health.revisionCount), limit: format(health.admissionLimit) })}</p>
          {health.requestCount != null && health.archivedRevisions != null && <p>{t(p + "ledgerRequests", {
            requests: format(health.requestCount), archived: format(health.archivedRevisions),
          })}</p>}
          {health.hotBytes != null && health.hotByteLimit != null && health.archivedBytes != null && <p>{t(p + "ledgerStorage", {
            used: mib(health.hotBytes), limit: mib(health.hotByteLimit), archived: mib(health.archivedBytes),
          })}</p>}
          {health.revisionsLast24h != null && <p>{t(p + "ledgerGrowth", { count: format(health.revisionsLast24h) })}</p>}
          {ledger.level === "normal" && ledger.days != null && <p>{t(p + "ledgerEta", { days: ledger.days })}</p>}
          <p className="text-muted-foreground">{t(p + "ledgerScope")}</p>
        </div>}
      </DetailPopover>
      {loadFailed && onRetry ? <button type="button" onClick={onRetry}
        className="rounded px-1 font-medium text-foreground underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
        {t(p + "retry")}
      </button> : null}
    </div>
    {diagnostics && shownCycle && diagnostics.coverageFromMs != null && diagnostics.coverageFromMs > shownCycle.startsAtMs
      ? <p>{t(p + "coverageGap", { start: new Date(shownCycle.startsAtMs).toISOString(), coverage: new Date(diagnostics.coverageFromMs).toISOString() })}</p> : null}
    {historyGap && state?.reason !== capability?.reason && <p>{t(p + "reason.historyIncomplete")}</p>}
    {diagnostics?.pendingRequests ? <p>{t(p + "pendingRequests", { count: diagnostics.pendingRequests })}</p> : null}
    {diagnostics?.boundaryNeedsReconcile ? <p>{t(p + "boundaryPending")}</p> : null}
    {shownCycle ? <p>
      {t(accountResetBucketKey(shownCycle.bucketId))}{": "}
      {ended
        ? t(p + "cycleEnded", { start: time(shownCycle.startsAtMs), end: time(shownCycle.endsAtMs) })
        : shownCycle.endsAtMs != null
          ? t(p + "cycleRange", { start: time(shownCycle.startsAtMs), end: time(shownCycle.endsAtMs) })
          : t(p + "cycleOpen", { start: time(shownCycle.startsAtMs) })}
    </p> : null}
    {!loadFailed && (diagnostics?.ledgerError || legacyLedger) && <div className="flex flex-wrap items-center gap-x-2 rounded-md bg-amber-50 px-2 py-1 text-amber-900" role="status">
      <span>{manualOnly ? t(p + "cause." + cause) : recovery?.status === "recovering" ? t(p + "recovering") : recovery?.status === "needsReview"
        ? t(p + "needsReview", { issues: recovery.count }) : t(p + "reason.ledgerUnavailable")}</span>
      {blocked != null && Number.isSafeInteger(blocked) && blocked >= 0 && <span className="font-medium">
        {t(p + (blocked === 0 ? "noBlockedUsers" : recovery?.ownerBlocked ? "ownerAndUsers" : "blockedUsers"), { users: blocked })}
      </span>}
      {checkKnown && <span>{t(p + "check." + check)}</span>}
      {recovery && !manualOnly && onRecheck && <Button type="button" variant="outline" size="sm" disabled={checking} onClick={onRecheck}>
        {t(p + (checking ? "checking" : "recheck"))}
      </Button>}
    </div>}
    {!diagnostics?.ledgerError && !loadFailed && state?.syncStatus === "stale" && onRecheck && (
      <Button type="button" variant="outline" size="sm" disabled={checking} onClick={onRecheck}>
        {t(p + (checking ? "checking" : "resync"))}
      </Button>
    )}
    {allowReview && preview && diagnostics?.supportsCounterReview && !loadFailed && !isTenantWindow() &&
      <CounterReview key={`${preview.shareId}:${preview.configRevision}`} preview={preview} onApplied={onRetry} />}
    {ledger && ledger.level !== "normal" && <p role="status" className={cn(
      "leading-5 tabular-nums", ledger.level === "notice" ? "text-foreground"
        : ledger.level === "warning" ? "text-amber-800 dark:text-amber-300" : "text-destructive",
    )}>
      {ledger.level !== "limited" && <strong>{t(p + (ledger.level === "notice" ? "ledgerNotice"
        : ledger.level === "warning" ? "ledgerWarning" : "ledgerCritical"))} · </strong>}
      {ledger.level === "limited" ? t(p + "reason.ledgerCapacityLimit") :
        t(p + "capacityWarning", { percent: format(ledger.percent) })}
      {ledger.level !== "limited" && ledger.days != null && <> · {t(p + "ledgerEta", { days: ledger.days })}</>}
      {health?.lowDiskSpace && <> · {t(p + "ledgerDisk")}</>}
    </p>}
  </div>;
}

function CounterReview({ preview, onApplied }: { preview: AccountResetPreview; onApplied?: () => void }) {
  const { t, i18n } = useTranslation();
  const p = "share.userLimit.accountReset.";
  const [result, setResult] = useState<ShareCounterReview>();
  const [pending, setPending] = useState(false);
  const [failed, setFailed] = useState(false);
  const run = async (fingerprint?: string) => {
    if (pending) return;
    setPending(true);
    setFailed(false);
    try {
      const { shareId, configRevision } = preview;
      const review = fingerprint ? await shareApi.repairCounters(shareId, configRevision, fingerprint)
        : await shareApi.reviewCounters(shareId, configRevision);
      setResult(review);
      if (review.status === "applied") onApplied?.();
    } catch {
      setResult(undefined);
      setFailed(true);
    } finally {
      setPending(false);
    }
  };
  return <details className="pt-1">
    <summary className="cursor-pointer text-foreground">{t(p + "reviewTitle")}</summary>
    <div className="mt-1 grid justify-items-start gap-1 rounded-md border border-input p-2">
      <p>{t(p + "reviewHint")}</p>
      {result && <p role="status">{t(p + (result.status === "blocked" ? "blocked." + result.reason : "review." + result.status), {
        requests: result.requests, users: result.users, tokens: result.deltaTokens?.toLocaleString(i18n.language),
      })}</p>}
      {result?.status === "ready" && result.beforeTokens != null && result.afterTokens != null && (
        <p className="tabular-nums">{t(p + "totalChange", {
          before: result.beforeTokens.toLocaleString(i18n.language), after: result.afterTokens.toLocaleString(i18n.language),
        })}</p>
      )}
      {failed && <p role="alert" className="text-destructive">{t(p + "reviewFailed")}</p>}
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="outline" size="sm" disabled={pending} onClick={() => void run()}>
          {t(p + (pending ? "checking" : "checkTotals"))}
        </Button>
        {result?.status === "ready" && result.fingerprint && <Button type="button" variant="outline" size="sm" disabled={pending}
          onClick={() => void run(result.fingerprint)}>{t(p + "applyTotals")}</Button>}
      </div>
    </div>
  </details>;
}
