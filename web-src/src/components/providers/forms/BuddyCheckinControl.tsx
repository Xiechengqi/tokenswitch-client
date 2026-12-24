import React from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { WorkBuddyActivities } from "./WorkBuddyActivities";
import { useTranslation } from "react-i18next";
import { authCheckin, authGetCheckin, authSetCheckinPolicy, type ManagedAuthAccount } from "@/lib/api/auth";
import { oauthQuotaAccountKey, oauthQuotaRootKey } from "@/lib/query/oauthQuotaKeys";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { CalendarCheck, Clock3, UserRound } from "lucide-react";
import { Switch } from "@/components/ui/switch";
import { cn } from "@/lib/utils";
import { OpsHelp } from "./WorkBuddyOpsUi";
import { ProviderAccountOpsCard } from "@/server/providers/bundles/ProviderAccountOpsCard";

export function BuddyCheckinNotice({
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

export function BuddyCheckinControl({ account, editable = false, reauthorize, children }: {
  account: ManagedAuthAccount;
  editable?: boolean;
  reauthorize?: boolean;
  children?: React.ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const client = useQueryClient();
  const id = React.useId();
  const codeBuddy = account.provider === "codebuddy_oauth" && account.buddy?.site === "intl"
    && account.buddy.checkinSupported === true;
  const eligible = account.provider === "workbuddy_oauth" || codeBuddy;
  const key = ["account-checkin", account.id, account.authIdentityGeneration, account.provider];
  const query = useQuery({
    queryKey: key,
    queryFn: ({ signal }) => authGetCheckin(account.id, account.authIdentityGeneration, signal),
    enabled: eligible,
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
      if (codeBuddy) {
        if (result.lastResult?.status === "success" || result.lastResult?.status === "already") {
          await client.invalidateQueries({ queryKey: oauthQuotaAccountKey(account.provider, account.id, account.authIdentityGeneration) });
        }
        return;
      }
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
  if (!eligible) return null;
  if (!view || query.isError || !view.supported || (codeBuddy && !view.international)) {
    if (!editable && !query.isError && view && !view.supported) return null;
    const message = t(query.isError ? "workBuddyCheckin.loadError"
      : !view ? "workBuddyCheckin.loading" : "workBuddyCheckin.unsupported");
    const notice = (
      <BuddyCheckinNotice
        message={message}
        reload={query.isError ? () => void query.refetch() : undefined}
      />
    );
    return editable ? <ProviderAccountOpsCard summary={message} wrapSummary>{notice}{children}</ProviderAccountOpsCard> : notice;
  }
  const busy = policy.isPending || run.isPending;
  const waiting = view.nextRetryAt != null && view.nextRetryAt > Date.now();
  const needsLogin = account.requiresReauthorization || reauthorize || revoked;
  const exhausted = (view.attemptsToday ?? 0) >= 6 && !view.todayCheckedIn;
  // Discovery belongs to the worker. Never assume Beijing time before the
  // server confirms an eligible status without a campaign clock.
  const discovering = codeBuddy && !view.timezone && !view.scheduleTimezone && view.automaticSupported === true;
  const localClock = codeBuddy && !view.timezone && view.automaticSupported === true
    && view.scheduleTimezone === "Asia/Shanghai";
  let timeZone = view.timezone || (localClock || !view.international ? "Asia/Shanghai" : undefined);
  try { new Intl.DateTimeFormat(i18n.language, { timeZone }); } catch { timeZone = undefined; }
  const day = new Intl.DateTimeFormat("en-CA", { timeZone });
  const statusToday = !!timeZone && view.lastResult && day.format(view.lastResult.atMs) === day.format(Date.now());
  const confirmed = view.lastResult?.status === "already" || view.lastResult?.status === "success";
  const undated = view.international && !timeZone && confirmed;
  const recovered = view.lastResult?.status === "authentication_required" && view.nextRetryAt === 0;
  const shownStatus = view.todayCheckedIn ? "checked" : needsLogin ? "authentication_required"
    : view.pending ? "pending" : undated ? "undated"
    : confirmed || (timeZone && !statusToday) || recovered ? "unconfirmed"
    : view.lastResult?.status ?? "unconfirmed";
  const format = (at: number, showSeconds = false) => new Intl.DateTimeFormat(i18n.language, {
    timeZone, month: "short", day: "numeric", hour: "2-digit", minute: "2-digit",
    second: showSeconds ? "2-digit" : undefined, hourCycle: "h23",
  }).format(at);
  const schedule = !view.enabled ? "disabled" : needsLogin ? "pausedAuth"
    : view.pauseReason === "unbound" ? "pausedBinding" : "scheduled";
  const zoneLabel = discovering ? t("intlCheckin.clockPending") : localClock ? t("intlCheckin.localClock")
    : view.international ? timeZone || t("buddyOps.unknown") : t("workBuddyCheckin.timezone");
  const scheduleLabel = view.international && schedule === "scheduled"
    ? [view.time, zoneLabel].join(" ") : t(`workBuddyCheckin.${schedule}`, { time: view.time });
  const unchecked = codeBuddy && shownStatus === "unconfirmed" && view.lastResult?.message === "not_checked_in";
  const statusLabel = unchecked && statusToday ? t("intlCheckin.unchecked")
    : unchecked && !timeZone ? t("intlCheckin.lastUnchecked") : t(`workBuddyCheckin.status.${shownStatus}`);
  if (!editable) return (
    <div className="text-xs" data-account-checkin={account.id}>
      <p role="status" className="text-muted-foreground">
        {t("workBuddyCheckin.title")} · {statusLabel}
        {view.quotaPending ? ` · ${t("workBuddyCheckin.quotaPending")}` : ""}
        {" · "}{scheduleLabel}
      </p>
    </div>
  );

  // Keep the draft and in-flight mutations above the collapsible content.
  const policyLabel = schedule === "scheduled" ? `${t("workBuddyCheckin.auto")} · ${scheduleLabel}` : scheduleLabel;
  const summary = codeBuddy ? `${statusLabel} · ${policyLabel}` : policyLabel;
  const hint = t(codeBuddy ? "intlCheckin.hint" : view.international ? "buddyOps.intl" : "workBuddyCheckin.hint");
  const cannotRun = busy || waiting || exhausted || view.todayCheckedIn || needsLogin || view.pauseReason === "unbound"
    || (view.international && !view.bound);
  const canSchedule = discovering || (!!timeZone && (codeBuddy ? view.automaticSupported === true : view.automaticSupported !== false));
  const blocked = codeBuddy && (!view.bound || needsLogin || !canSchedule);
  const guidance = !view.bound ? "workBuddyCheckin.pausedBinding"
    : needsLogin ? "buddyAuth.required"
    : view.lastErrorCode === "verification_required" || view.lastErrorCode === "access_denied" ? "buddyOps.restricted"
    : view.lastErrorCode === "status_unavailable" ? "intlCheckin.unavailable"
    : "intlCheckin.noZone";
  const receipt = statusToday && view.international ? view.lastResult?.receipt : null;
  return (
    <ProviderAccountOpsCard summary={summary} wrapSummary>
      <div className="space-y-3 text-xs [overflow-wrap:anywhere]" data-account-checkin={account.id}>
        <p className="flex items-center gap-1.5 text-muted-foreground">
          <UserRound className="size-3.5 shrink-0" aria-hidden />
          {t("buddyOps.accountTarget", { account: managedAuthAccountLabel(account) })}
        </p>
        <section className="space-y-3 rounded-lg border border-border bg-card p-3">
          <div className="flex items-center gap-3">
            <span className="grid size-8 shrink-0 place-items-center rounded-md bg-emerald-500/10 text-emerald-700 dark:text-emerald-400">
              <CalendarCheck className="size-[17px]" aria-hidden />
            </span>
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
              <div className="flex items-center gap-1.5">
                <Label htmlFor={`${id}-auto`} className="leading-5">{t("workBuddyCheckin.auto")}</Label>
                <OpsHelp description={hint} id={`${id}-hint`} />
              </div>
              <span role="status" className={cn("rounded-full px-2 py-0.5",
                view.todayCheckedIn ? "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400"
                  : needsLogin || view.lastErrorCode ? "bg-amber-500/10 text-amber-800 dark:text-amber-300"
                  : "bg-muted text-muted-foreground")}>{statusLabel}</span>
            </div>
            <Switch id={`${id}-auto`} aria-describedby={`${id}-hint`} checked={view.enabled}
              disabled={busy || !validTime || ((!canSchedule || blocked) && !view.enabled)}
              onCheckedChange={(enabled) => policy.mutate(enabled)} />
          </div>
          {codeBuddy && blocked && <p className="text-muted-foreground" role="status">{t(guidance)}</p>}
          {discovering && !blocked && view.enabled && <p className="text-muted-foreground">{t("intlCheckin.discover")}</p>}
          {localClock && !blocked && <p className="text-muted-foreground">{t("intlCheckin.localClockHint")}</p>}
          {codeBuddy && <p className="text-amber-800 dark:text-amber-300">{t("intlCheckin.risk")}</p>}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Label htmlFor={`${id}-time`} className="text-xs font-normal leading-5">{t("workBuddyCheckin.time")}</Label>
              <Input id={`${id}-time`} type="time" value={time} aria-describedby={`${id}-delay`} onChange={(event) => setDraft({
                time: event.target.value, revision: draft?.revision ?? view.revision,
              })} disabled={busy || blocked} className="h-8 min-h-8 w-28 px-2 text-sm" />
              <span className="text-muted-foreground">{zoneLabel}</span>
              {time !== view.time && <Button type="button" size="sm" disabled={busy || blocked || !validTime}
                onClick={() => policy.mutate(view.enabled)}>{t("workBuddyCheckin.save")}</Button>}
            </div>
            <div className="ml-auto flex flex-wrap items-center justify-end gap-2">
              {view.international && !codeBuddy && <Button type="button" size="sm" variant="outline" disabled={cannotRun}
                onClick={() => run.mutate(true)}>{t("buddyOps.checkStatus")}</Button>}
              <Button type="button" size="sm" variant="outline" disabled={cannotRun || (!codeBuddy && undated) || (view.international && view.pending)}
                onClick={() => run.mutate(false)}>{t("workBuddyCheckin.now")}</Button>
            </div>
          </div>
          <p id={`${id}-delay`} className="text-muted-foreground">{t("workBuddyCheckin.delay")}</p>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-border pt-2 tabular-nums text-muted-foreground empty:hidden">
            {schedule !== "scheduled" && <span>{scheduleLabel}</span>}
            {view.effectiveEnabled && view.nextScheduledAt != null && !needsLogin && !discovering && (
              <span className="inline-flex items-center gap-1.5">
                <Clock3 className="size-3.5 shrink-0" aria-hidden />
                {view.nextScheduledAt <= Date.now() ? t("workBuddyCheckin.due")
                  : t("workBuddyCheckin.next", { time: format(view.nextScheduledAt, true) })}
              </span>
            )}
            {view.lastConfirmedAt != null && <span>{t("workBuddyCheckin.lastConfirmed", { time: format(view.lastConfirmedAt) })}</span>}
            {!view.todayCheckedIn && !undated && view.lastAttemptAt != null && <span>{t("workBuddyCheckin.lastAttempt", {
              time: format(view.lastAttemptAt), count: view.attemptsToday ?? 0,
            })}</span>}
            {receipt && (!codeBuddy || receipt.credit != null) && <span>{t(`buddyOps.${receipt.source}`)} · {receipt.credit ?? "—"} credits
              {!codeBuddy && <> · {t("buddyOps.checkinStreak")} {receipt.streakDays ?? "—"}</>}</span>}
            {view.quotaPending && <span>{t("workBuddyCheckin.quotaPending")}</span>}
            {view.lastErrorCode && <span>{t("workBuddyCheckin.lastError", { code: view.lastErrorCode })}</span>}
          </div>
          {exhausted && <p className="text-amber-800 dark:text-amber-300">{t("workBuddyCheckin.exhausted")}</p>}
          {(policy.isError || run.isError) && <p role="alert" className="text-destructive">{t("workBuddyCheckin.actionError")}</p>}
        </section>
        {children}
        {account.provider === "workbuddy_oauth" && account.buddy?.site === "cn" && view.bound && !view.international && <WorkBuddyActivities account={account} />}
      </div>
    </ProviderAccountOpsCard>
  );
}
