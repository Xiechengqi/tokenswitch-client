import { useEffect, useState } from "react";
import { useIsMutating, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CalendarCheck, ExternalLink, RefreshCw, UserRound } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { subscriptionApi, type CachedOauthQuota } from "@/lib/api/subscription";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { oauthQuotaAccountKey } from "@/lib/query/oauthQuotaKeys";
import { formatOauthQuotaRetryDelay, oauthQuotaSnapshotFromEnvelope } from "@/lib/query/oauthQuotaSnapshot";
import { cn } from "@/lib/utils";
import { buildBuddyQuotaSummary } from "@/utils/buddyQuotaSummary";

const rewards = [
  ["Free", 25, 50, 50, 100],
  ["Pro", 50, 100, 100, 100],
  ["Pro+", 100, 100, 100, 100],
  ["Ultra", 200, 100, 100, 100],
] as const;
const product = "codebuddy_oauth";

export function CodeBuddyCheckinGuide({ account, catalogError, embedded = false }: {
  account: ManagedAuthAccount;
  catalogError?: unknown;
  embedded?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const client = useQueryClient();
  const { id: accountId, authIdentityGeneration: generation } = account;
  const key = oauthQuotaAccountKey(product, accountId, generation);
  // The regular footer fetches upstream on cache miss. A guide may only read
  // the local snapshot until the user explicitly asks for a refresh.
  const cacheKey = [...key, "cached"];
  const mutationKey = [...key, "refresh"];
  const snapshot = (envelope: CachedOauthQuota | null) => {
    if (envelope && envelope.authProvider !== product) throw new Error("Unexpected quota provider");
    return oauthQuotaSnapshotFromEnvelope(envelope, { accountId, authIdentityGeneration: generation }) ?? null;
  };
  const query = useQuery({
    queryKey: cacheKey,
    queryFn: async () => snapshot(await subscriptionApi.getCachedOauthQuota(
      product, accountId, undefined, undefined, generation,
    )),
    retry: false,
    refetchOnWindowFocus: false,
  });
  const refreshing = useIsMutating({ mutationKey }) > 0;
  const refresh = useMutation({
    mutationKey,
    retry: false,
    mutationFn: async () => {
      const quota = snapshot(await subscriptionApi.refreshOauthQuota(
        product, accountId, product, undefined, undefined, true, generation,
      ));
      if (!quota) throw new Error("Missing quota snapshot");
      return quota;
    },
    onSuccess: async (quota) => {
      await client.cancelQueries({ queryKey: key });
      if (!client.getQueryState(cacheKey)) return;
      client.setQueryData(key, quota);
      client.setQueryData(cacheKey, quota);
    },
    // A failed request can still persist a backoff. Only reread the local cache.
    onError: () => client.invalidateQueries({ queryKey: cacheKey, exact: true }),
  });
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  const quota = query.isError ? null : query.data;
  const needsLogin = account.requiresReauthorization || requiresProviderReauthorization(catalogError)
    || requiresProviderReauthorization(refresh.error);
  // A successful snapshot's nextRefreshAt schedules background polling only.
  const retry = quota?.success ? null : formatOauthQuotaRetryDelay(quota?.nextRefreshAt, now);
  const partial = quota?.quotaStatus === "partial" || !!quota?.buddyPlan?.partial
    || !!quota?.staleTierNames?.length || !!quota?.unobservedTiers?.length;
  const planName = quota?.success && !partial
    ? quota.buddyPlan?.name?.trim().match(/^(Free|Pro\+?|Ultra)(?: Plan)?(?: Subscription)?$/i)?.[1].toLowerCase()
    : undefined;
  const paid = quota?.buddyPlan?.paid;
  const plan = paid == null || paid === (planName !== "free") ? planName : undefined;
  const packages = quota?.success ? quota.tiers.filter(tier =>
    /^codebuddy_package_[1-9]\d*$/.test(tier.name) && (!tier.scope || tier.scope === "account")) : [];
  const summary = packages.length ? buildBuddyQuotaSummary(packages, t, now, partial, "intl") : null;
  const at = quota?.queriedAt;
  const link = i18n.language.startsWith("zh")
    ? "https://www.codebuddy.ai/docs/zh/ide/Account/check-in-credits"
    : "https://www.codebuddy.ai/docs/ide/Account/check-in-credits";

  return (
    <div className="space-y-3 text-xs leading-5 [overflow-wrap:anywhere]">
      {!embedded && <p className="flex items-center gap-1.5 text-muted-foreground">
        <UserRound className="size-3.5 shrink-0" aria-hidden />
        {t("buddyOps.accountTarget", { account: managedAuthAccountLabel(account) })}
      </p>}
      <section className="space-y-3 rounded-lg border border-border bg-card p-3">
        <div className="flex flex-wrap items-center gap-2">
          <span className="grid size-8 shrink-0 place-items-center rounded-md bg-emerald-500/10 text-emerald-700 dark:text-emerald-400">
            <CalendarCheck className="size-[17px]" aria-hidden />
          </span>
          <h3 className="text-sm font-medium">{t("intlCheckin.title")}</h3>
          <span className="rounded-full bg-muted px-2 text-muted-foreground">{t("workBuddyOauth.intlSite")}</span>
          <Button asChild size="sm" variant="link" className="ml-auto h-auto p-0">
            <a href={link} target="_blank" rel="noopener noreferrer">
              {t("intlCheckin.rules")} <ExternalLink className="size-3.5" aria-hidden />
            </a>
          </Button>
        </div>
        <p>{t("intlCheckin.desktop")}</p>
        <div className="overflow-hidden rounded-md border">
          <table className="w-full table-fixed text-center tabular-nums">
            <caption className="sr-only">{t("intlCheckin.milestones")}</caption>
            <thead className="bg-muted/50 text-muted-foreground">
              <tr>
                <th scope="col" className="py-1.5 font-medium">{t("intlCheckin.plan")}</th>
                <th scope="col" className="font-medium">{t("intlCheckin.daily")}</th>
                {[3, 7, 14].map(day => <th scope="col" key={day} className="font-medium">
                  {t("intlCheckin.day", { day })}
                </th>)}
              </tr>
            </thead>
            <tbody className="divide-y">
              {rewards.map(([name, daily, ...bonuses]) => {
                const current = plan === name.toLowerCase();
                return (
                  <tr key={name} aria-current={current || undefined}
                    className={cn(current && "bg-emerald-500/10 font-semibold text-emerald-800 dark:text-emerald-300")}>
                    <th className="py-1.5 font-medium" scope="row">{name}</th>
                    <td>{daily}</td>
                    {bonuses.map((bonus, index) => <td key={index}>+{bonus}</td>)}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        <p className="text-muted-foreground">{t("intlCheckin.milestones")}</p>
        <div className="space-y-1.5 border-t pt-3">
          <div className="flex flex-wrap items-center gap-2">
            <h4 className="font-medium">{t("intlCheckin.credits")}</h4>
            {at != null && at > 0 && <span className="text-muted-foreground">
              {t("intlCheckin.updated", { time: new Date(at).toLocaleString(i18n.language) })}
            </span>}
            <Button type="button" size="sm" variant="outline" className="ml-auto"
              disabled={needsLogin || refreshing || query.isFetching || !!retry}
              onClick={() => refresh.mutate()}>
              <RefreshCw className={cn("size-3.5", refreshing && "animate-spin")} aria-hidden />
              {t("intlCheckin.refresh")}
            </Button>
          </div>
          <div role="status" aria-live="polite" className="max-h-28 overflow-y-auto tabular-nums" title={summary?.details}>
            {summary?.text || (query.isPending ? t("intlCheckin.loading") : t("subscription.workBuddyCreditsUnavailable"))}
            {partial && <p>{t("subscription.quotaPartial")}</p>}
            {retry && <p>{t("subscription.retryAfter", { time: retry })}</p>}
          </div>
          {needsLogin ? <p className="text-amber-800 dark:text-amber-300">{t("buddyAuth.required")}</p>
            : (query.isError || refresh.isError || (refresh.isSuccess && !quota?.success)) &&
              <p role="alert" className="text-destructive">{t("intlCheckin.error")}</p>}
          <p className="text-muted-foreground">{t("intlCheckin.details")}</p>
        </div>
      </section>
    </div>
  );
}
