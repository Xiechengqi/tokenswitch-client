import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Loader2 } from "lucide-react";
import { ResetBalance, ResetCard } from "./ResetCard";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { invokeCommand } from "@/lib/runtime";
import { oauthQuotaAccountKey } from "@/lib/query/oauthQuotaKeys";
import {
  currentResetGrants, heldResetGrants, resetDeadlines, resetDescription, resetLabels, resetStale, utcTime,
} from "@/utils/claudeLimitResets";
import type { ClaudeLimitResets, ClaudeResetGrant } from "@/types/subscription";

type Target = { providerId: string; expectedRevision: number; accountId: string; authIdentityGeneration: number };
type View = { status?: ClaudeLimitResets | null; confirmationToken?: string; blocked?: boolean; cycleEnabled?: boolean };
type Receipt = {
  operationId: string; createdAtMs: number; outcome: string; cleared: string[];
  cooldownUntilMs?: number | null; cycleAdvanced: boolean;
};
type Confirmation = { token: string; operationId: string; grant: ClaudeResetGrant; until: number; cycle: boolean };

export function ClaudeLimitResetPanel({ target, accountLabel }: { target: Target; accountLabel: string }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [now, setNow] = useState(Date.now);
  const [dialog, setDialog] = useState<Confirmation | null>(null);
  const [notice, setNotice] = useState("");
  const key = ["claude_limit_reset_status", target] as const;
  const historyKey = ["claude_limit_reset_history", target] as const;
  const options = { cache: "no-store" as const };
  const summary = useQuery({
    queryKey: key, queryFn: () => invokeCommand<View>("claude_limit_reset_status", target, options),
    retry: false, refetchOnWindowFocus: false,
  });
  const history = useQuery({
    queryKey: historyKey,
    queryFn: () => invokeCommand<{ operations: Receipt[] }>("list_claude_limit_reset_operations", target, options),
    retry: false,
  });
  const status = summary.data?.status;
  const grants = currentResetGrants(status, now);
  const held = heldResetGrants(status, now);
  const stale = !status || resetStale(status, now);
  const remaining = status?.eligible == null || (!held.length && stale)
    ? null : held.reduce((sum, g) => sum + g.resetsLeft, 0);
  const cooldown = status?.cooldownUntilMs && status.cooldownUntilMs > now ? status.cooldownUntilMs : null;
  const backoff = status?.retryAtMs && status.retryAtMs > now ? status.retryAtMs : null;
  const refreshQuota = () => void client.invalidateQueries({
    queryKey: oauthQuotaAccountKey("claude_oauth", target.accountId, target.authIdentityGeneration),
  });
  const scope = (names: string[]) => names.map(w => t("claudeReset." + w)).join(" / ");

  useEffect(() => { setNow(Date.now()); }, [status]);
  useEffect(() => {
    const deadlines = [
      ...resetDeadlines(status), dialog?.until, status?.retryAtMs, status?.weeklyResetsAtMs, status?.cooldownUntilMs,
    ].filter((at): at is number => at != null && at > now);
    const update = () => setNow(Date.now());
    // Long-lived grants can exceed the browser's signed 32-bit timer range.
    const delay = Math.min(86_400_000, Math.max(1, Math.min(...deadlines) - Date.now()));
    const timer = deadlines.length ? window.setTimeout(update, delay) : undefined;
    document.addEventListener("visibilitychange", update);
    return () => { window.clearTimeout(timer); document.removeEventListener("visibilitychange", update); };
  }, [status, dialog, now]);

  const read = useMutation({
    retry: false,
    onMutate: () => setNotice(""),
    mutationFn: async ({ operationId, prepare }: { prepare?: boolean; operationId?: string }) => {
      if (operationId) {
        const result = await invokeCommand<{ current: View }>("recheck_claude_limit_reset_operation", { ...target, operationId }, options);
        return result.current;
      }
      return invokeCommand<View>("claude_limit_reset_status", { ...target, force: true, prepare: !!prepare }, options);
    },
    onSuccess: ({ confirmationToken, ...view }, action) => {
      const time = Date.now();
      setNow(time);
      client.setQueryData(key, view);
      refreshQuota();
      const ready = heldResetGrants(view.status, time).find(g => g.state === "ready");
      if (action.prepare && !view.blocked && ready && confirmationToken && view.status &&
          !resetStale(view.status, time) && !(view.status.cooldownUntilMs && view.status.cooldownUntilMs > time)) {
        setNotice("");
        setDialog({ token: confirmationToken, operationId: crypto.randomUUID(), grant: ready,
          until: Math.min(ready.expiresAtMs ?? Infinity, view.status.fetchedAtMs + 120_000),
          cycle: !!view.cycleEnabled && ready.clears.includes("seven_day") });
      } else {
        setNotice(view.blocked ? "blockedHistory" : action.operationId ? "checked"
          : action.prepare ? "notReady" : "");
      }
    },
    onError: () => { setNotice("readError"); void summary.refetch(); },
  });
  const consume = useMutation({
    retry: false,
    mutationFn: async (action: Confirmation) => {
      const request = { ...target, operationId: action.operationId };
      try {
        return await invokeCommand<Receipt>("claude_limit_reset_consume", { ...request, confirmationToken: action.token }, options);
      } catch {
        // A lost response only permits a receipt lookup, never another POST to the upstream.
        return invokeCommand<Receipt>("get_claude_limit_reset_operation", request, options);
      }
    },
    onSuccess: r => setNotice(r.outcome === "unknown" ? "unknown" : r.outcome === "reset" ? "reset" : "rejected"),
    onError: () => setNotice("unconfirmed"),
    onSettled: () => {
      setDialog(null);
      setNow(Date.now());
      void client.invalidateQueries({ queryKey: key });
      void client.invalidateQueries({ queryKey: historyKey });
      refreshQuota();
    },
  });
  const busy = summary.isFetching || read.isPending || consume.isPending;
  // The button only requests a live preflight. A cached "blocked" or expired
  // snapshot must not prevent the administrator from discovering a fresh grant.
  const canCheck = held.length > 0 && !backoff && !cooldown && !summary.data?.blocked;
  const preparing = read.isPending && !!read.variables?.prepare;
  const grantState = (grant: ClaudeResetGrant) => {
    if (stale) return t("claudeReset.stale");
    if (grant.state === "blocked") {
      if (grant.blockedReason) return t("claudeReset." + grant.blockedReason);
      if (grant.useRequiresLimit && status?.atLimit === false) return t("claudeReset.needsLimit");
    }
    return t("claudeReset." + grant.state);
  };
  return (
    <ResetCard
      title={t("claudeReset.cardTitle")}
      description={t("claudeReset.description")}
      refreshing={summary.isFetching || (read.isPending && !preparing)}
      refreshDisabled={busy || !!backoff || !!dialog}
      onRefresh={() => read.mutate({})}
    >
      {summary.isLoading ? (
        <div className="flex items-center justify-center gap-2 py-5 text-sm text-muted-foreground">
          <Loader2 className="h-4 w-4 animate-spin" />
          {t("common.loading")}
        </div>
      ) : (
        <ResetBalance
          label={t("claudeReset.remaining")}
          count={remaining}
          unit={t("codexBankedReset.availableUnit")}
          action={t("claudeReset.use")}
          onUse={() => read.mutate({ prepare: true })}
          pending={preparing || consume.isPending}
          disabled={busy || !!dialog || !canCheck}
        >
          {grants.map((g, i) => (
            <div key={i} className="space-y-1 rounded-md bg-muted px-3 py-2 text-xs text-muted-foreground">
              <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
                <span className="font-medium text-foreground">{resetLabels[g.kind]}{grants.length > 1 && ` ×${g.resetsLeft}`}</span>
                <span>{grantState(g)}</span>
              </div>
              {g.clears.length > 0 && <p>{g.clears.map(w =>
                t("claudeReset." + w) + (g.percentUsed[w] != null ? " " + g.percentUsed[w] + "%" : "")
              ).join(" · ")}</p>}
              {g.startsAtMs != null && g.startsAtMs > now &&
                <p className="font-mono">{t("claudeReset.starts", { time: utcTime(g.startsAtMs) })}</p>}
              {g.expiresAtMs != null &&
                <p className="font-mono">{t("claudeReset.expires", { time: utcTime(g.expiresAtMs) })}</p>}
            </div>
          ))}
          {!grants.length && <p className="rounded-md border border-dashed border-border-default px-3 py-4 text-sm text-muted-foreground">
            {t("claudeReset." + (summary.isError ? "readError" : stale || status?.eligible == null ? "notChecked"
              : status.eligible ? "empty" : "ineligible"))}
          </p>}
          <div className="space-y-1 text-xs text-muted-foreground">
            {cooldown && <p>{t("claudeReset.cooldownEnds", { time: utcTime(cooldown) })}</p>}
            {status?.weeklyResetsAtMs != null && status.weeklyResetsAtMs > now &&
              <p>{t("claudeReset.weeklyAt", { time: utcTime(status.weeklyResetsAtMs) })}</p>}
            {backoff && <p>{t("claudeReset.retryAt", { time: utcTime(backoff) })}</p>}
            {notice && <p role="status" className="font-medium text-foreground">{t("claudeReset." + notice)}</p>}
          </div>
        </ResetBalance>
      )}
      {history.isError && <p role="alert">{t("claudeReset.historyError")}</p>}
      {!!history.data?.operations.length && <details>
        <summary className="cursor-pointer font-medium">{t("claudeReset.history")}</summary>
        {history.data.operations.map(r => <div key={r.operationId} className="mt-2 flex flex-wrap items-center gap-2 text-xs">
          <span>{utcTime(r.createdAtMs)} · {t("claudeReset." + r.outcome)} {scope(r.cleared)}</span>
          {r.cycleAdvanced && <span>{t("claudeReset.advanced")}</span>}
          {r.outcome === "unknown" && <Button type="button" variant="outline" size="sm" disabled={busy || !!backoff}
            onClick={() => read.mutate({ operationId: r.operationId })}>{t("claudeReset.recheck")}</Button>}
        </div>)}
      </details>}
      {dialog && <ConfirmDialog isOpen title={t("claudeReset.confirm")} highlight={accountLabel}
        message={[resetDescription(dialog.grant, false, t), scope(dialog.grant.clears),
          t("claudeReset.irreversible"), t(dialog.cycle ? "claudeReset.cycle" : "claudeReset.noCycle"),
          now >= dialog.until && t("claudeReset.expired")].filter(Boolean).join("\n")}
        confirmText={t("claudeReset.use")} confirmDisabled={busy || now >= dialog.until}
        onCancel={() => setDialog(null)} onConfirm={() => { if (Date.now() < dialog.until) consume.mutate(dialog); }} />}
    </ResetCard>
  );
}
