import React from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { authCheckin, authGetCheckin, authSetCheckinPolicy, type ManagedAuthAccount } from "@/lib/api/auth";
import { oauthQuotaRootKey } from "@/lib/query/oauthQuotaKeys";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";

export function WorkBuddyCheckinControl({ account, editable = false }: { account: ManagedAuthAccount; editable?: boolean }) {
  const { t, i18n } = useTranslation();
  const client = useQueryClient();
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
    mutationFn: () => authCheckin(account.id, account.authIdentityGeneration),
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
  if (!view || query.isError) return <p className="text-xs text-muted-foreground" role="status">
    {t(query.isError ? "workBuddyCheckin.loadError" : "workBuddyCheckin.loading")}
    {query.isError ? <Button type="button" size="sm" variant="ghost" onClick={() => void query.refetch()}>{t("workBuddyCheckin.reload")}</Button> : null}
  </p>;
  if (!view.supported) return !editable ? null : <p className="text-xs text-muted-foreground">{t("workBuddyCheckin.unsupported")}</p>;
  const busy = policy.isPending || run.isPending;
  const waiting = view.nextRetryAt != null && view.nextRetryAt > Date.now();
  const needsLogin = account.requiresReauthorization || revoked;
  const exhausted = (view.attemptsToday ?? 0) >= 6 && !view.todayCheckedIn;
  const status = view.todayCheckedIn ? "checked" : needsLogin ? "authentication_required"
    : view.pending ? "pending" : view.lastResult?.status ?? "unconfirmed";
  const statusToday = view.lastResult && new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Shanghai" }).format(view.lastResult.atMs)
    === new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Shanghai" }).format(Date.now());
  const recovered = view.lastResult?.status === "authentication_required" && view.nextRetryAt === 0;
  const shownStatus = !view.todayCheckedIn && !view.pending && !needsLogin && view.lastResult &&
    (!statusToday || recovered) ? "unconfirmed" : status;
  const format = (at: number) => new Intl.DateTimeFormat(i18n.language, {
    timeZone: "Asia/Shanghai", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false,
  }).format(at);
  const schedule = !view.enabled ? "disabled" : needsLogin ? "pausedAuth"
    : view.pauseReason === "unbound" ? "pausedBinding" : "scheduled";
  return <div className="space-y-2 text-xs" data-account-checkin={account.id}>
    <p role="status" className="text-muted-foreground">
      {!editable && `${t("workBuddyCheckin.title")} · `}
      {t(`workBuddyCheckin.status.${shownStatus}`)}
      {view.quotaPending ? ` · ${t("workBuddyCheckin.quotaPending")}` : ""}
      {" · "}{t(`workBuddyCheckin.${schedule}`, { time: view.time })}
    </p>
    {editable ? <>
      <div className="flex flex-wrap items-center gap-2">
        <label className="flex items-center gap-2">
          <Switch checked={view.enabled} disabled={busy || !validTime} onCheckedChange={(enabled) => policy.mutate(enabled)} aria-label={t("workBuddyCheckin.auto")} />
          {t("workBuddyCheckin.auto")}
        </label>
        <Input type="time" value={time} onChange={(e) => setDraft({
            time: e.target.value, revision: draft?.revision ?? view.revision,
          })} disabled={busy}
          aria-label={t("workBuddyCheckin.time")} className="h-8 w-28" />
        <span className="text-muted-foreground">{t("workBuddyCheckin.timezone")}</span>
        <Button type="button" size="sm" variant="outline" disabled={busy || !validTime || time === view.time}
          onClick={() => policy.mutate(view.enabled)}>{t("workBuddyCheckin.save")}</Button>
        <Button type="button" size="sm" variant="outline" disabled={busy || waiting || exhausted || view.todayCheckedIn || needsLogin || view.pauseReason === "unbound"}
          onClick={() => run.mutate()}>{t("workBuddyCheckin.now")}</Button>
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground">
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
      {exhausted && <p className="text-amber-700">{t("workBuddyCheckin.exhausted")}</p>}
      <p className="text-muted-foreground">{t("workBuddyCheckin.hint")}</p>
      {policy.isError || run.isError ? <p role="alert" className="text-destructive">{t("workBuddyCheckin.actionError")}</p> : null}
    </> : null}
  </div>;
}
