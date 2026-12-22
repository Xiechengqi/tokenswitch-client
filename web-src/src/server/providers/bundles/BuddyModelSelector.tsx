import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { useTranslation } from "react-i18next";
import { Input } from "@/components/ui/input";
import { providersApi, type BuddyAccountModels, type BuddyProviderType } from "@/lib/api/providers";
import { managedAccountKeys } from "@/lib/query/accounts";
import { EditableModelInput, type ModelInputProps } from "./EditableModelInput";

export function useBuddyModelCatalog(
  providerType: string | undefined,
  accountId: string,
  authIdentityGeneration: number | undefined,
  enabled: boolean,
) {
  const supported = providerType === "workbuddy_oauth" || providerType === "codebuddy_oauth";
  const ready = Boolean(accountId && authIdentityGeneration != null);
  const scope = JSON.stringify([providerType, accountId, authIdentityGeneration]);
  const client = useQueryClient();
  const [changes, setChanges] = useState<{ scope: string; added: number; removed: number; changed: number }>();
  const forceRefresh = useRef<{ scope: string } | null>(null);
  const query = useQuery({
    // Account mutation invalidations already target this prefix, including
    // reauthorization and deletion. Never retain another account's placeholder.
    queryKey: [...managedAccountKeys.all, "buddy-model-catalog", providerType, accountId, authIdentityGeneration],
    enabled: supported && ready && enabled,
    queryFn: ({ signal }) => providersApi.fetchBuddyAccountModels({
      providerType: providerType as BuddyProviderType,
      accountId,
      authIdentityGeneration: authIdentityGeneration!,
    }, forceRefresh.current?.scope === scope, signal),
    staleTime: 8 * 60_000,
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
  });
  useEffect(() => {
    if (!enabled || !ready || query.error || !query.data) return;
    const expiry = Math.min(...query.data.models.map((m) => m.raw?.observation?.cooldownUntilMs ?? Infinity));
    if (!Number.isFinite(expiry)) return;
    // Ask the server to re-evaluate authorization when a cooldown elapses.
    const timer = window.setTimeout(() => void query.refetch(), Math.max(1000, expiry - Date.now() + 100));
    return () => window.clearTimeout(timer);
  }, [enabled, ready, query.data, query.error, query.refetch]);
  useEffect(() => {
    if (!ready || !requiresProviderReauthorization(query.error)) return;
    // Invalidate only the account list. The catalog shares its prefix.
    void client.invalidateQueries({ queryKey: managedAccountKeys.all, exact: true });
    void client.invalidateQueries({ queryKey: ["account-checkin", accountId, authIdentityGeneration] });
  }, [client, ready, query.error, accountId, authIdentityGeneration]);
  return {
    supported, ready, changes: changes?.scope === scope && !query.error ? changes : undefined,
    // A failed refetch can retain old React Query data. Only the server can
    // authorize a stale snapshot for the current account and generation.
    data: !ready || query.error ? undefined : query.data,
    error: query.error, isFetching: query.isFetching,
    refresh: async () => {
      if (!supported || !ready || query.isFetching) return;
      const pending = { scope };
      forceRefresh.current = pending;
      try {
        const previous = query.data;
        const { data, error } = await query.refetch();
        if (forceRefresh.current !== pending) return;
        if (!previous || !data || error || data.stale || previous.stale) {
          setChanges(undefined);
          return;
        }
        const before = new Map(previous.models.map((m) => [m.id, m.raw?.capabilities]));
        let added = 0, changed = 0;
        for (const model of data.models) {
          if (!before.has(model.id)) added++;
          else if (JSON.stringify(before.get(model.id)) !== JSON.stringify(model.raw?.capabilities)) changed++;
          before.delete(model.id);
        }
        setChanges({ scope, added, changed, removed: before.size });
      } finally {
        if (forceRefresh.current === pending) forceRefresh.current = null;
      }
    },
  };
}

export type BuddyModelCatalogControl = ReturnType<typeof useBuddyModelCatalog>;

type BuddyModel = BuddyAccountModels["models"][number];

export function isSelectableBuddyModel(model: BuddyModel) {
  const caps = model.raw?.capabilities;
  return caps?.selectable ?? (caps?.reasoningCapabilityKnown === true
    && (caps.reasoning === false || Boolean(caps.reasoningDefault)));
}

function BuddyReasoningDefault({ model, stale }: { model?: BuddyModel; stale?: boolean }) {
  const { t } = useTranslation();
  const caps = model?.raw?.capabilities;
  const observation = model?.raw?.observation;
  if (caps?.unavailableReason === "cooldown" && observation?.cooldownUntilMs) {
    return <span className="block text-xs text-amber-700">
      {t(observation.outcome === "account_limited" ? "buddyModels.accountCooldown" : "buddyModels.modelCooldown",
        { time: new Date(observation.cooldownUntilMs).toLocaleString() })}
    </span>;
  }
  if (model && !isSelectableBuddyModel(model)) {
    return <span className="block text-xs text-amber-700">
      {t(caps?.unavailableReason === "missing_reasoning_default" ? "buddyModels.missingDefault" : "buddyModels.reasoningUnknown")}
    </span>;
  }
  return <span className="block text-xs text-muted-foreground">
    {observation && <span className="block">{t(observation.outcome === "succeeded"
      ? "buddyModels.observedSuccess" : "buddyModels.observedRejection",
      { time: new Date(observation.observedAtMs).toLocaleString() })}</span>}
    {caps?.reasoningCapabilityKnown === true && caps.reasoning === false
      ? t("buddyModels.reasoningNone")
      : caps?.reasoningDefault ? t(stale ? "buddyModels.reasoningCachedDefault" : "buddyModels.reasoningDefault", { effort: caps.reasoningDefault })
      : t("buddyModels.reasoningUnknown")}
  </span>;
}

export function BuddyReasoningNotice({ catalog }: { catalog?: BuddyModelCatalogControl }) {
  const { t } = useTranslation();
  return catalog?.supported ? <p className="text-xs text-muted-foreground">{t("buddyModels.reasoningPolicy")}</p> : null;
}

/** Keeps the existing editable value; discovery never changes or saves it. */
export function BuddyUpstreamModelInput({ catalog, ...input }: ModelInputProps & {
  catalog?: BuddyModelCatalogControl;
}) {
  const { t } = useTranslation();
  if (!catalog?.supported) {
    const { onValueChange, ...field } = input;
    return <Input {...field} onChange={(event) => onValueChange(event.target.value)} />;
  }
  const models = catalog.data?.models ?? [];
  const excluded = catalog.data?.catalogExclusions;
  const canAutoSelect = models.some(isSelectableBuddyModel);
  const selected = input.value.trim();
  const options = [
    { id: "auto", upstreamModel: "auto", displayName: t("buddyModels.auto"), raw: undefined },
    ...models.filter((model) => model.id !== "auto"),
  ];
  const missing = catalog.data && !catalog.error && !catalog.data.stale && selected
    && selected !== "auto" && !models.some((model) => model.id === selected);
  const model = models.find((item) => item.id === selected);
  const blocked = model && !isSelectableBuddyModel(model);
  const details = <>
    <BuddyPrice price={catalog.data?.stale || catalog.error ? undefined : catalog.data?.pricing?.[selected]} />
    {selected === "auto" ? <p>{t("buddyModels.reasoningAuto")}</p>
      : model && !blocked && <BuddyReasoningDefault model={model} stale={catalog.data?.stale} />}
    <BuddyReasoningNotice catalog={catalog} />
    <p>{t("buddyModels.autoHint")}</p>
    {catalog.data && !catalog.error && <div className="border-t pt-2">
      {!catalog.data.stale && t("buddyModels.updated", { time: new Date(catalog.data.fetchedAtMs).toLocaleString() })}
      {catalog.changes && <p>{t("buddyModels.changes", {
        added: catalog.changes.added, removed: catalog.changes.removed, changed: catalog.changes.changed,
      })}</p>}
      {excluded && Object.values(excluded).some((n) => n > 0) && <p>
        {t("buddyModels.excluded", { disabled: excluded.upstream_disabled,
          identity: excluded.not_enabled_for_generation_identity, unreviewed: excluded.not_reviewed_by_server })}
      </p>}
    </div>}
  </>;
  return <EditableModelInput {...input} details={details} ready={catalog.ready} isFetching={catalog.isFetching} refresh={catalog.refresh}
    labels={{ choose: t("buddyModels.choose"), search: t("buddyModels.search"), refresh: t("buddyModels.refresh"), noMatch: t("buddyModels.noMatch") }}
    options={options.map((model) => ({
      id: model.id, name: model.displayName || model.id,
      disabled: model.id === "auto" ? !canAutoSelect : !isSelectableBuddyModel(model),
      detail: model.id !== "auto" ? <>
        <span className="block text-xs text-muted-foreground">
          {t(model.raw?.capabilities?.images === true ? "buddyModels.imageInput"
            : model.raw?.capabilities?.images === false ? "buddyModels.textInput" : "buddyModels.unknownImageInput")}
        </span>
        <BuddyPrice price={catalog.data?.stale ? undefined : catalog.data?.pricing?.[model.id]} />
        <BuddyReasoningDefault model={model} stale={catalog.data?.stale} />
      </> : null,
    }))}>
    {blocked && <BuddyReasoningDefault model={model} />}
    <div role="status" className="text-xs text-muted-foreground empty:hidden">
      {!catalog.ready ? t("buddyModels.selectAccount") : catalog.isFetching ? t("buddyModels.loading")
        : requiresProviderReauthorization(catalog.error) ? t("buddyAuth.required")
        : catalog.error ? t("buddyModels.failed", { message: catalog.error.message })
        : catalog.data ? <>
          {catalog.data.stale && t("buddyModels.stale", {
            time: new Date(catalog.data.fetchedAtMs).toLocaleString(),
          })}
          {!canAutoSelect ? <span className="block text-amber-700">{t(models.length ? "buddyModels.noEligible" : "buddyModels.empty")}</span> : null}
        </> : null}
    </div>
    {missing ? <p className="text-xs text-amber-700">{t("buddyModels.missing")}</p> : null}
  </EditableModelInput>;
}

function BuddyPrice({ price }: { price?: NonNullable<BuddyAccountModels["pricing"]>[string] }) {
  const { t } = useTranslation();
  if (!price) return null;
  const number = (n: number) => Number(n.toFixed(4));
  // Show the schedule as a rule. A window alone cannot prove the price charged now.
  const now = Date.now();
  const offers = price.offers.filter((offer) =>
    (offer.from == null || Date.parse(offer.from) <= now)
    && (offer.until == null || Date.parse(offer.until) > now));
  return <span className="block text-xs text-muted-foreground [overflow-wrap:anywhere]">
    {[price.rate != null ? number(price.rate) + "×" : price.floating ? t("buddyOps.floating") : null, price.tier].filter(Boolean).join(" · ")}
    {offers.map((item, i) => <span className="block" key={i}>
      {[t("buddyOps.offer"), item.label, item.rate != null && number(item.rate) + "×",
        item.windows.join(", "), item.timezone, item.from, item.until].filter(Boolean).join(" · ")}
    </span>)}
  </span>;
}
