import { useEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { providersApi } from "@/lib/api/providers";
import { Badge } from "@/components/ui/badge";
import { EditableModelInput, type ModelInputProps } from "./EditableModelInput";

export const zenModelCatalogKey = ["provider-model-catalog", "opencode-zen"] as const;

export function useZenModelCatalog(familyId: string, enabled: boolean) {
  const supported = familyId === "family.opencode_zen";
  const force = useRef(false);
  const query = useQuery({
    queryKey: zenModelCatalogKey,
    enabled: supported && enabled,
    queryFn: ({ signal }) => providersApi.fetchZenModels(force.current, signal),
    staleTime: 8 * 60_000,
    refetchInterval: supported && enabled ? 8 * 60_000 : false,
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
  });
  return {
    supported, data: query.data, error: query.error, isFetching: query.isFetching,
    refresh: async () => {
      if (!supported || query.isFetching) return;
      force.current = true;
      try { await query.refetch(); } finally { force.current = false; }
    },
  };
}

export type ZenModelCatalogControl = ReturnType<typeof useZenModelCatalog>;

export function ZenUpstreamModelInput({ catalog, ...input }: ModelInputProps & { catalog: ZenModelCatalogControl }) {
  const { t } = useTranslation();
  const [showAll, setShowAll] = useState(false);
  const models = catalog.data?.models ?? [];
  const selectedId = input.value.trim().replace(/\([^()]+\)$/, "");
  const selected = models.find((m) => m.id === selectedId);
  const capabilities = selected?.effectiveCapabilities;
  const observations = capabilities?.observations;
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    setNow(Date.now());
    if (!observations && !capabilities?.imageExpiresAtMs) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [observations, capabilities?.imageExpiresAtMs]);
  const recent = observations?.history.filter((entry) => entry.expiresAtMs > now) ?? [];
  const current = recent.filter((row, i) => recent.findIndex((r) => r.operation === row.operation && r.source === row.source) === i);
  const images = !catalog.data?.stale && !catalog.error && capabilities?.images && (capabilities.imageExpiresAtMs ?? 0) > now;
  const missing = input.value.trim() && catalog.data && !catalog.error && !catalog.data.stale && !selected;
  const selectedEfforts = !catalog.data?.stale && !catalog.error
    ? selected?.effectiveCapabilities?.reasoningEfforts ?? [] : [];
  const reason = (key: NonNullable<typeof selected>["unavailableReason"]) => key ? t(`zenModels.reason.${key}`) : "";
  const details = <>
    <p className="text-xs text-muted-foreground">{t("zenModels.hint")}</p>
    {catalog.data && !catalog.data.stale && !catalog.error && <p>
      {t("zenModels.updated", { time: new Date(catalog.data.fetchedAtMs).toLocaleString() })}
    </p>}
    {selected?.selectable ? <div className="space-y-1 text-xs text-muted-foreground">
      {selected.protocol ? <p>{t("zenModels.protocol", { protocol: selected.protocol })}</p> : null}
      {images && selected.capabilities?.inputModalities.includes("image")
        ? <p>{t("zenModels.images")}</p> : null}
      {observations ? <div>
        <p>{t("zenModels.observations")} · {observations.version}</p>
        <p>{t("zenModels.observationScope")}</p>
        {current.length === 0 ? <p>{t("zenModels.unverified")}</p> : null}
        {current.map((entry) => <p key={[entry.operation, entry.source].join("-")}>
          {t(`zenModels.${entry.operation}`)} · {t(`zenModels.${entry.source}`)} · {new Date(entry.atMs).toLocaleString()}
          {entry.firstTokenMs != null ? ` · ${t("zenModels.firstToken", { ms: entry.firstTokenMs })}` : null}
          {entry.medianFirstTokenMs != null && !!entry.sampleCount &&
            <span className="block">{t("zenModels.median", { ms: entry.medianFirstTokenMs, samples: entry.sampleCount })}</span>}
          {entry.stages?.totalMs != null && <span className="block tabular-nums">
            {(["runtimeMs", "queueMs", "headersMs", "firstOutputMs", "totalMs"] as const).map(key => {
              const ms = entry.stages?.[key];
              return ms != null ? t(`zenModels.${key}`, { ms }) : null;
            }).filter(Boolean).join(" · ")}
          </span>}
        </p>)}
      </div> : null}
      {selected.maxOutputTokens ? <p>{t("zenModels.output", { count: selected.maxOutputTokens })}</p> : null}
      {selectedEfforts.length > 0 ? <p>{t("zenModels.efforts", { values: selectedEfforts.join(", ") })}</p> : null}
      {!catalog.data?.stale && !catalog.error && selected.effectiveCapabilities?.structuredOutput
        ? <p>{t("zenModels.structured")}</p> : null}
    </div> : null}
  </>;
  return <EditableModelInput {...input} details={details} ready isFetching={catalog.isFetching} refresh={catalog.refresh}
    labels={{ choose: t("zenModels.choose"), search: t("zenModels.search"), refresh: t("zenModels.refresh"), noMatch: t("zenModels.noMatch") }}
    controls={<label className="flex cursor-pointer items-center gap-2 text-xs">
      <input type="checkbox" checked={showAll} onChange={(event) => setShowAll(event.target.checked)} />{t("zenModels.showAll")}
    </label>}
    options={models.filter((m) => showAll || m.selectable).map((m) => ({
      id: m.id, value: m.upstreamModel, name: m.displayName, disabled: !m.selectable,
      badge: m.pricing === "free" ? <Badge variant="secondary">{t("zenModels.free")}</Badge> : null,
      detail: <span className="block text-xs text-muted-foreground">
        {m.unavailableReason ? reason(m.unavailableReason)
          : m.contextWindow ? t("zenModels.context", { count: m.contextWindow }) : null}
        {m.selectable && m.protocol ? <span> · {m.protocol}</span> : null}
        {m.pricingSource === "legacy_id" ? <span className="block">{t("zenModels.legacy")}</span> : null}
      </span>,
    }))}>
    <div role="status" className="text-xs text-muted-foreground empty:hidden">
      {catalog.isFetching ? t("zenModels.loading") : catalog.error ? t("zenModels.failed") : null}
      {catalog.data && (catalog.data.stale || catalog.error) ? <span className="block">{t("zenModels.stale", {
        time: new Date(catalog.data.fetchedAtMs).toLocaleString(),
      })}</span> : null}
      {catalog.data && !catalog.isFetching && !models.some((m) => m.selectable) ? <span className="block">{t("zenModels.empty")}</span> : null}
    </div>
    {selected?.selectable ? <div className="space-y-1 text-xs text-muted-foreground empty:hidden">
      {!images && selected.capabilities?.inputModalities.includes("image") && <p>{t("zenModels.imagesPending")}</p>}
      {observations?.cooldowns.filter((entry) => entry.untilMs > now).map((entry) =>
        <p key={entry.scope} className="text-amber-700">{t(`zenModels.${entry.scope}`, {
          time: new Date(entry.untilMs).toLocaleString(),
        })} · {t(entry.cause === "free_lane_gate" ? "zenModels.cooldownGate"
          : entry.cause === "upstream_rate_limit" ? "zenModels.cooldownRate"
          : entry.cause === "upstream_access_rejected" ? "zenModels.cooldownAccess"
          : "zenModels.cooldownUnknown")}</p>
      )}
      {selected.capabilities?.tools === false ? <p>{t("zenModels.noTools")}</p> : null}
    </div> : null}
    {missing ? <p className="text-xs text-amber-700">{t("zenModels.missing")}</p> : null}
    {selected?.unavailableReason ? <p className="text-xs text-amber-700">{reason(selected.unavailableReason)}</p> : null}
  </EditableModelInput>;
}
