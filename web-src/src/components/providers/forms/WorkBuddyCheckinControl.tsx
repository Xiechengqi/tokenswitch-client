import React from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { WorkBuddyActivities } from "./WorkBuddyActivities";
import { useTranslation } from "react-i18next";
import { authCheckin, authGetCheckin, authSetCheckinPolicy, type ManagedAuthAccount } from "@/lib/api/auth";
import { oauthQuotaRootKey } from "@/lib/query/oauthQuotaKeys";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { FeatureToggleList, FeatureToggleRow } from "@/server/providers/FeatureToggleRow";
import { ProviderAccountOpsCard } from "@/server/providers/bundles/ProviderAccountOpsCard";

export function WorkBuddyCheckinNotice({
  message, reload,
}: {
  message: string;
  reload?: () => void;
}) {
  const { t } = useTranslation();
  return (
    <p className="text-xs text-muted-foreground" role="status">
      {message}
      {reload && <Button type="button" size="sm" variant="ghost" onClick={reload}>
        {t("workBuddyCheckin.reload")}
      </Button>}
    </p>
  );
}

export function WorkBuddyCheckinControl({ account, editable = false }: { account: ManagedAuthAccount; editable?: boolean }) {
  const { t, i18n } = useTranslation();
  const client = useQueryClient();
  const id = React.useId();
  const key = ["account-checkin", account.id, account.authIdentityGeneration];
  const query = useQuery({
    queryKey: key,
    queryFn: ({ signal }) => authGetCheckin(account.id, account.authIdentityGeneration, signal),
    enabled: account.provider === "workbuddy_oauth",
    staleTime: 30_000,
    refetchInterval: editable ? 30_000 : false,
    retry: false,
  });
  const [draft, setDraft] = React.useState<{ time: string; revision: number }>();
  const view = query.data;
  const time = draft?.time ?? view?.time ?? "09:00";
  const revoked = view?.reason === "needs_relogin" || view?.pauseReason === "needs_relogin";
  React.useEffect(() => {
    // The worker can notice a revoked token while the editor stays open.
    // Avoid refetching every model catalog under the account list prefix.
    if (revoked && !account.requiresReauthorization) {
      void client.invalidateQueries({ queryKey: ["managed-auth-accounts"], exact: true });
      void client.invalidateQueries({ queryKey: ["managed-auth-status", account.provider] });
    }
  }, [client, revoked, account.provider, account.requiresReauthorization]);
  const validTime = /^(?:[01]\d|2[0-3]):[0-5]\d$/.test(time);
  const cancelRead = () => client.cancelQueries({ queryKey: key, exact: true });
  const policy = useMutation({
    onMutate: cancelRead,
    mutationFn: (enabled: boolean) => authSetCheckinPolicy(account.id, account.authIdentityGeneration, draft?.revision ?? view!.revision, enabled, time),
    onSuccess: async (result) => {
      await cancelRead();
      client.setQueryData(key, result);
      setDraft(undefined);
    },
    onError: () => {
      setDraft(undefined);
      void client.invalidateQueries({ queryKey: key });
    },
  });
  const run = useMutation({
    onMutate: cancelRead,
    mutationFn: (statusOnly?: boolean) => statusOnly
      ? authCheckin(account.id, account.authIdentityGeneration, true)
      : authCheckin(account.id, account.authIdentityGeneration),
    onSuccess: async (result) => {
      await cancelRead();
      client.setQueryData(key, result);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["managed-auth-status", account.provider] }),
        client.invalidateQueries({ queryKey: ["managed-auth-accounts"], exact: true }),
        client.invalidateQueries({ queryKey: oauthQuotaRootKey(account.provider) }),
        client.invalidateQueries({ queryKey: ["subscription"] }),
        client.invalidateQueries({ queryKey: ["providers"] }),
        client.invalidateQueries({ queryKey: ["share"] }),
      ]);
    },
    onError: () => { void client.invalidateQueries({ queryKey: key }); },
  });
  if (account.provider !== "workbuddy_oauth") return null;
  if (!view || query.isError || !view.supported) {
    if (!editable && !query.isError && view && !view.supported) return null;
    const message = t(query.isError ? "workBuddyCheckin.loadError"
      : !view ? "workBuddyCheckin.loading" : "workBuddyCheckin.unsupported");
    const notice = (
      <WorkBuddyCheckinNotice
        message={message}
        reload={query.isError ? () => void query.refetch() : undefined}
      />
    );
    return editable ? <ProviderAccountOpsCard summary={message} wrapSummary>{notice}</ProviderAccountOpsCard> : notice;
  }
  const busy = policy.isPending || run.isPending;
  const waiting = view.nextRetryAt != null && view.nextRetryAt > Date.now();
  const needsLogin = account.requiresReauthorization || revoked;
  const exhausted = (view.attemptsToday ?? 0) >= 6 && !view.todayCheckedIn;
  const status = view.todayCheckedIn ? "checked" : needsLogin ? "authentication_required"
    : view.pending ? "pending" : view.lastResult?.status ?? "unconfirmed";
  let timeZone = view.timezone || (view.international ? "UTC" : "Asia/Shanghai");
  try { new Intl.DateTimeFormat(i18n.language, { timeZone }); } catch { timeZone = "UTC"; }
  const day = new Intl.DateTimeFormat("en-CA", { timeZone });
  const statusToday = view.lastResult && day.format(view.lastResult.atMs) === day.format(Date.now());
  const recovered = view.lastResult?.status === "authentication_required" && view.nextRetryAt === 0;
  const shownStatus = !view.todayCheckedIn && !view.pending && !needsLogin && view.lastResult &&
    (!statusToday || recovered) ? "unconfirmed" : status;
  const format = (at: number) => new Intl.DateTimeFormat(i18n.language, {
    timeZone, month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false,
  }).format(at);
  const schedule = !view.enabled ? "disabled" : needsLogin ? "pausedAuth"
    : view.pauseReason === "unbound" ? "pausedBinding" : "scheduled";
  const scheduleLabel = view.international && schedule === "scheduled"
    ? [view.time, view.timezone].join(" ") : t(`workBuddyCheckin.${schedule}`, { time: view.time });
  const statusLine = (
    <p role="status" className="text-muted-foreground">
      {!editable && `${t("workBuddyCheckin.title")} · `}
      {t(`workBuddyCheckin.status.${shownStatus}`)}
      {view.quotaPending ? ` · ${t("workBuddyCheckin.quotaPending")}` : ""}
      {" · "}{scheduleLabel}
    </p>
  );
  if (!editable) return <div className="text-xs" data-account-checkin={account.id}>{statusLine}</div>;

  // Keep the draft and in-flight mutations above the collapsible content.
  const summary = schedule === "scheduled" ? `${t("workBuddyCheckin.auto")} · ${scheduleLabel}` : scheduleLabel;
  return (
    <ProviderAccountOpsCard summary={summary} accountLabel={managedAuthAccountLabel(account)} wrapSummary>
      <div className="space-y-2 text-xs" data-account-checkin={account.id}>
        <FeatureToggleList>
          <FeatureToggleRow
            id={`${id}-auto`}
            label={t("workBuddyCheckin.auto")}
            description={t(view.international ? "buddyOps.intl" : "workBuddyCheckin.hint")}
            checked={view.enabled}
            disabled={busy || !validTime || (view.automaticSupported === false && !view.enabled)}
            onCheckedChange={(enabled) => policy.mutate(enabled)}
          />
          <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
            <Label htmlFor={`${id}-time`} className="flex items-baseline gap-2 font-normal">
              {t("workBuddyCheckin.time")}
              <span className="text-xs text-muted-foreground">{view.international ? view.timezone || t("buddyOps.unknown") : t("workBuddyCheckin.timezone")}</span>
            </Label>
            <div className="flex flex-wrap items-center gap-2">
              <Input id={`${id}-time`} type="time" value={time} onChange={(event) => setDraft({
                time: event.target.value, revision: draft?.revision ?? view.revision,
              })} disabled={busy} className="h-8 w-28" />
              <Button type="button" size="sm" variant="outline" disabled={busy || !validTime || time === view.time}
                onClick={() => policy.mutate(view.enabled)}>{t("workBuddyCheckin.save")}</Button>
            </div>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
            <div className="min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]">
              {statusLine}
              <div className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground empty:hidden">
                {view.lastAttemptAt != null && <span>{t("workBuddyCheckin.lastAttempt", {
                  time: format(view.lastAttemptAt), count: view.attemptsToday ?? 0,
                })}</span>}
                {view.lastConfirmedAt != null && <span>{t("workBuddyCheckin.lastConfirmed", { time: format(view.lastConfirmedAt) })}</span>}
                {view.effectiveEnabled && view.nextScheduledAt != null && !needsLogin && <span>
                  {view.nextScheduledAt <= Date.now() ? t("workBuddyCheckin.due")
                    : t("workBuddyCheckin.next", { time: format(view.nextScheduledAt) })}
                </span>}
                {view.lastErrorCode && <span>{t("workBuddyCheckin.lastError", { code: view.lastErrorCode })}</span>}
              </div>
            </div>
            {view.international && <Button type="button" size="sm" variant="outline"
              disabled={busy || !view.bound || waiting || exhausted || view.todayCheckedIn || needsLogin}
              onClick={() => run.mutate(true)}>{t("buddyOps.checkStatus")}</Button>}
            <Button type="button" size="sm" variant="outline"
              disabled={busy || (view.international && !view.bound) || waiting || exhausted || view.todayCheckedIn || needsLogin || view.pauseReason === "unbound"}
              onClick={() => run.mutate(false)}>{t("workBuddyCheckin.now")}</Button>
          </div>
        </FeatureToggleList>
        {view.history && view.history.length > 0 && <details className="rounded-md border p-2">
          <summary className="cursor-pointer">{t("buddyOps.history")} · {view.history.length}</summary>
          {view.history.map((row, index) => <div key={index} className="mt-2 flex flex-wrap gap-x-3">
            <span>{format(row.atMs)} · {t(`workBuddyCheckin.status.${row.status}`)}</span>
            {row.receipt && <span>{t(`buddyOps.${row.receipt.source}`)} · {row.receipt.credit ?? "—"} credits · {t("buddyOps.checkinStreak")} {row.receipt.streakDays ?? "—"}</span>}
          </div>)}
        </details>}
        {account.buddy?.site === "cn" && view.bound && !view.international && <WorkBuddyActivities account={account} />}
        {exhausted && <p className="text-amber-700">{t("workBuddyCheckin.exhausted")}</p>}
        {policy.isError || run.isError ? <p role="alert" className="text-destructive">{t("workBuddyCheckin.actionError")}</p> : null}
      </div>
    </ProviderAccountOpsCard>
  );
}
