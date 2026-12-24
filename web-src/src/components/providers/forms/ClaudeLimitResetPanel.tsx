import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { RefreshCw, RotateCcw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { invokeCommand } from "@/lib/runtime";
import { oauthQuotaAccountKey } from "@/lib/query/oauthQuotaKeys";
import { currentResetGrants, resetDeadlines, resetDescription, resetStale, utcTime } from "@/utils/claudeLimitResets";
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
  const stale = !status || resetStale(status, now);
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
      const ready = currentResetGrants(view.status, time).find(g => g.state === "ready");
      if (action.prepare && ready && confirmationToken && view.status && !resetStale(view.status, time)) {
        setNotice("");
        setDialog({ token: confirmationToken, operationId: crypto.randomUUID(), grant: ready,
          until: Math.min(ready.expiresAtMs ?? Infinity, view.status.fetchedAtMs + 120_000),
          cycle: !!view.cycleEnabled && ready.clears.includes("seven_day") });
      } else {
        setNotice(view.blocked ? "blockedHistory" : action.operationId ? "checked" : action.prepare ? "changed" : "");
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
  const available = !stale && grants.some(g => g.state === "ready");
  return (
    <section className="space-y-3 text-sm">
      <div className="flex flex-wrap items-center gap-2">
        <h4 className="mr-auto font-medium">{t("claudeReset.title")}</h4>
        <Button type="button" size="sm" variant="outline" disabled={busy || !!backoff} onClick={() => read.mutate({})}>
          <RefreshCw className="mr-1.5 h-4 w-4" />{t("claudeReset.refresh")}
        </Button>
        <Button type="button" size="sm" disabled={busy || !available || !!backoff} onClick={() => read.mutate({ prepare: true })}>
          <RotateCcw className="mr-1.5 h-4 w-4" />{t("claudeReset.use")}
        </Button>
      </div>
      {grants.map((g,i) => (
        <div key={i} className="space-y-1 rounded-md border border-border p-3">
          <div className="font-medium">{resetDescription(g, stale, t)}</div>
          <div className="text-xs text-muted-foreground">
            {g.clears.map(w => t("claudeReset." + w) + (g.percentUsed[w] != null ? " " + g.percentUsed[w] + "%" : "")).join(" · ")}
            {g.state === "scheduled" && g.startsAtMs && " · " + t("claudeReset.starts", { time: utcTime(g.startsAtMs) })}
          </div>
        </div>
      ))}
      {!grants.length && !busy && <p className="text-muted-foreground">
        {t("claudeReset." + (summary.isError ? "readError" : stale || status?.eligible == null ? "notChecked" : status.eligible ? "empty" : "ineligible"))}
      </p>}
      {status?.cooldownUntilMs && status.cooldownUntilMs > now && <p>{t("claudeReset.cooldownEnds", { time: utcTime(status.cooldownUntilMs) })}</p>}
      {status?.weeklyResetsAtMs && status.weeklyResetsAtMs > now && <p>{t("claudeReset.weeklyAt", { time: utcTime(status.weeklyResetsAtMs) })}</p>}
      {backoff && <p>{t("claudeReset.retryAt", { time: utcTime(backoff) })}</p>}
      {notice && <p role="status" className="font-medium">{t("claudeReset." + notice)}</p>}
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
    </section>
  );
}
