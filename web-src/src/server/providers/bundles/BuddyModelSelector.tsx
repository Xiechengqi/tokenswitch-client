import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { useTranslation } from "react-i18next";
import { Input } from "@/components/ui/input";
import { providersApi, type BuddyAccountModels, type BuddyDiscoveryRow, type BuddyProviderType } from "@/lib/api/providers";
import { managedAccountKeys } from "@/lib/query/accounts";
import { EditableModelInput, type ModelInputProps, type ModelOption } from "./EditableModelInput";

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
  const [changes, setChanges] = useState<{ scope: string; added: string[]; removed: string[]; changed: string[] }>();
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
    scope, supported, ready, changes: changes?.scope === scope && !query.error ? changes : undefined,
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
        // An unavailable or changed comparison identity tells us nothing
        // about additions or removals in that comparison channel.
        const compare = previous.discovery?.comparison?.available === true
          && data.discovery?.comparison?.available === true
          && previous.discovery.comparisonRevision === data.discovery.comparisonRevision;
        const before = catalogSnapshot(previous, compare);
        const added: string[] = [], changed: string[] = [];
        for (const [id, signature] of catalogSnapshot(data, compare)) {
          if (!before.has(id)) added.push(id);
          else if (before.get(id) !== signature) changed.push(id);
          before.delete(id);
        }
        setChanges({ scope, added, changed, removed: [...before.keys()] });
      } finally {
        if (forceRefresh.current === pending) forceRefresh.current = null;
      }
    },
  };
}

function catalogSnapshot(data: BuddyAccountModels, compare: boolean) {
  const result = new Map<string, string>();
  for (const model of data.models) {
    result.set(model.id, JSON.stringify([model.raw?.capabilities, model.displayName]));
  }
  for (const row of data.discovery?.rows ?? []) {
    if (!compare && row.reason === "comparison_only") continue;
    result.set(row.id, JSON.stringify([row.reason, row.displayName, row.contextWindow,
      Boolean(row.productChannel), compare && Boolean(row.comparisonChannel)]));
  }
  return result;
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
    return <span className="block text-xs text-amber-700 dark:text-amber-400">
      {t(observation.outcome === "account_limited" ? "buddyModels.accountCooldown" : "buddyModels.modelCooldown",
        { time: new Date(observation.cooldownUntilMs).toLocaleString() })}
    </span>;
  }
  if (model && !isSelectableBuddyModel(model)) {
    return <span className="block text-xs text-amber-700 dark:text-amber-400">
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

function BuddyCatalogDetails({ catalog }: { catalog: BuddyModelCatalogControl }) {
  const { t } = useTranslation();
  const discovery = catalog.data?.discovery;
  const comparison = discovery?.comparison;
  const changes = catalog.changes;
  return <>
    {discovery && <>
      <p className="font-mono">{discovery.site.toUpperCase()} · {discovery.revision}</p>
      <p>{t(discovery.legacy ? "buddyModels.legacySummary" : "buddyModels.summary", {
        total: discovery.total, active: discovery.active.length, selectable: catalog.data?.models.filter(isSelectableBuddyModel).length,
      })}</p>
    </>}
    {comparison && <div className="mt-1 space-y-1">
      <p className="font-mono">{discovery?.comparisonRevision}</p>
      {comparison.available ? <>
        <p>{t("buddyModels.comparison", { total: comparison.total, added: comparison.added.length, removed: comparison.removed.length })}</p>
        {comparison.added.length > 0 && <p className="font-mono text-emerald-700 dark:text-emerald-400">+ {comparison.added.join(", ")}</p>}
        {comparison.removed.length > 0 && <p className="font-mono text-amber-700 dark:text-amber-400">− {comparison.removed.join(", ")}</p>}
        {!!comparison.capabilityDrift?.length && <p>{t("buddyModels.capabilityDrift")} {comparison.capabilityDrift.join(", ")}</p>}
        <p>{t("buddyModels.readOnly")}</p>
      </> : <p>{t("buddyModels.comparisonFailed")}</p>}
    </div>}
    {changes && <div className="mt-1">
      <p>{t("buddyModels.changes", { added: changes.added.length, removed: changes.removed.length, changed: changes.changed.length })}</p>
      {changes.added.length > 0 && <p className="font-mono">+ {changes.added.join(", ")}</p>}
      {changes.removed.length > 0 && <p className="font-mono">− {changes.removed.join(", ")}</p>}
      {changes.changed.length > 0 && <p className="font-mono">Δ {changes.changed.join(", ")}</p>}
    </div>}
  </>;
}

function BuddyContext({ size }: { size?: number | null }) {
  const { t } = useTranslation();
  return size != null && size > 0
    ? <span className="text-xs text-muted-foreground">{t("buddyModels.context", { size: size.toLocaleString() })}</span>
    : null;
}

function DiscoveryReason({ row }: { row: BuddyDiscoveryRow }) {
  const { t } = useTranslation();
  return <span className="block text-xs text-amber-700 dark:text-amber-400">
    {t(`buddyModels.reasons.${row.reason}`)}
    {row.productChannel && <> · {t("buddyModels.productChannel")}</>}
    {row.comparisonChannel && <> · {t("buddyModels.comparisonChannel")}</>}
  </span>;
}

/** Keeps the existing editable value; discovery never changes or saves it. */
export function BuddyUpstreamModelInput({ catalog, ...input }: ModelInputProps & {
  catalog?: BuddyModelCatalogControl;
}) {
  if (!catalog?.supported) {
    const { onValueChange, ...field } = input;
    return <Input {...field} onChange={(event) => onValueChange(event.target.value)} />;
  }
  return <BuddyBoundModelInput key={catalog.scope}
    {...input} catalog={catalog} />;
}

function BuddyBoundModelInput({ catalog, ...input }: ModelInputProps & { catalog: BuddyModelCatalogControl }) {
  const { t } = useTranslation();
  const [filter, setFilter] = useState<"all" | "selectable" | "restricted">("all");
  const discovery = catalog.data?.discovery;
  const order = new Map(discovery?.active.map((id, index) => [id, index]));
  const models = [...(catalog.data?.models ?? [])].sort((a, b) =>
    (order.get(a.id) ?? Infinity) - (order.get(b.id) ?? Infinity));
  const diagnostics = (discovery?.rows ?? []).filter((row) => row.id !== "auto");
  const selectable = models.filter(isSelectableBuddyModel).length;
  const excluded = catalog.data?.catalogExclusions;
  const canAutoSelect = selectable > 0;
  const selected = input.value.trim();
  const selectedDiagnostic = diagnostics.find((row) => row.id === selected);
  const options: ModelOption[] = [
    { id: "auto", name: t("buddyModels.auto"), disabled: catalog.data?.stale || !canAutoSelect },
    ...models.filter((model) => model.id !== "auto").map((model) => {
      const caps = model.raw?.capabilities;
      return {
        id: model.id, name: model.displayName || model.id,
        disabled: catalog.data?.stale || !isSelectableBuddyModel(model),
        detail: <>
          <span className="block text-xs text-muted-foreground">
            {caps?.images === true ? t("buddyModels.imageInput") : caps?.images === false
              ? t("buddyModels.textInput") : t("buddyModels.unknownImageInput")}
            {caps?.tools && <> · {t("buddyModels.tools")}</>}
            {!!caps?.contextWindow && <> · <BuddyContext size={caps.contextWindow} /></>}
          </span>
          <BuddyPrice price={catalog.data?.stale ? undefined : catalog.data?.pricing?.[model.id]} />
          <BuddyReasoningDefault model={model} stale={catalog.data?.stale} />
        </>,
      };
    }),
    ...diagnostics.map((row) => ({
      id: row.id, name: row.displayName || row.id, disabled: true,
      detail: <><BuddyContext size={row.contextWindow} /><DiscoveryReason row={row} /></>,
    })),
  ];
  const controls = discovery && <div className="space-y-2 text-xs">
    <div className="text-muted-foreground">
      {t(discovery.legacy ? "buddyModels.legacySummary" : "buddyModels.summary",
        { total: discovery.total, active: discovery.active.length, selectable })}
    </div>
    <div className="flex gap-1 rounded-md bg-muted p-1">
      {(["all", "selectable", "restricted"] as const).map((key) =>
        <button key={key} type="button" aria-pressed={key === filter} onClick={() => setFilter(key)}
          className="min-w-0 flex-1 rounded px-1 py-1 text-muted-foreground aria-pressed:bg-background aria-pressed:text-foreground aria-pressed:shadow-sm">
          {t(`buddyModels.filters.${key}`)}
        </button>)}
    </div>
  </div>;
  const missing = catalog.data && !catalog.error && !catalog.data.stale && selected
    && !selectedDiagnostic && selected !== "auto" && !models.some((model) => model.id === selected);
  const model = models.find((item) => item.id === selected);
  const blocked = model && !isSelectableBuddyModel(model);
  const details = <>
    <BuddyContext size={model?.raw?.capabilities?.contextWindow ?? selectedDiagnostic?.contextWindow} />
    <BuddyPrice price={catalog.data?.stale || catalog.error ? undefined : catalog.data?.pricing?.[selected]} />
    {selected === "auto" ? <p>{t("buddyModels.reasoningAuto")}</p>
      : model && !blocked && <BuddyReasoningDefault model={model} stale={catalog.data?.stale} />}
    <BuddyReasoningNotice catalog={catalog} />
    <p>{t("buddyModels.autoHint")}</p>
    {catalog.data && !catalog.error && <div className="border-t pt-2">
      {!catalog.data.stale && t("buddyModels.updated", { time: new Date(catalog.data.fetchedAtMs).toLocaleString() })}
      <BuddyCatalogDetails catalog={catalog} />
      {excluded && (excluded.upstream_disabled + excluded.not_enabled_for_generation_identity + excluded.not_reviewed_by_server > 0) && <p>
        {t("buddyModels.excluded", { disabled: excluded.upstream_disabled,
          identity: excluded.not_enabled_for_generation_identity, unreviewed: excluded.not_reviewed_by_server })}
      </p>}
      {!!excluded?.unsupported_capability && <p>
        {t("buddyModels.reasons.unsupported_capability")} · {excluded.unsupported_capability}
      </p>}
    </div>}
  </>;
  return <EditableModelInput {...input} details={details} ready={catalog.ready} isFetching={catalog.isFetching} refresh={catalog.refresh}
    labels={{ choose: t("buddyModels.choose"), search: t("buddyModels.search"), refresh: t("buddyModels.refresh"), noMatch: t("buddyModels.noMatch") }}
    controls={controls}
    options={options.filter((option) => !discovery || filter === "all"
      || (option.id !== "auto" && (filter === "restricted" ? option.disabled : !option.disabled)))}>
    {selectedDiagnostic && <DiscoveryReason row={selectedDiagnostic} />}
    {blocked && <BuddyReasoningDefault model={model} />}
    <div role="status" className="text-xs text-muted-foreground empty:hidden">
      {!catalog.ready ? t("buddyModels.selectAccount") : catalog.isFetching ? t("buddyModels.loading")
        : requiresProviderReauthorization(catalog.error) ? t("buddyAuth.required")
        : catalog.error ? t("buddyModels.failed", { message: catalog.error.message })
        : catalog.data ? <>
          {catalog.data.stale && t("buddyModels.stale", {
            time: new Date(catalog.data.fetchedAtMs).toLocaleString(),
          })}
          {!canAutoSelect ? <span className="block text-amber-700 dark:text-amber-400">{t(models.length || diagnostics.length ? "buddyModels.noEligible" : "buddyModels.empty")}</span> : null}
        </> : null}
    </div>
    {missing ? <p className="text-xs text-amber-700 dark:text-amber-400">{t("buddyModels.missing")}</p> : null}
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
