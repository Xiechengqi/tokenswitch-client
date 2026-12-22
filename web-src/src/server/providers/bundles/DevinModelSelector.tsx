import { useRef } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { providersApi } from "@/lib/api/providers";
import { managedAccountKeys } from "@/lib/query/accounts";
import { EditableModelInput, type ModelInputProps } from "./EditableModelInput";

const CATALOG_TTL_MS = 5 * 60_000;

export function useDevinModelCatalog(
  supported: boolean,
  accountId: string,
  generation: number | undefined,
  enabled: boolean,
) {
  const ready = Boolean(accountId && generation != null);
  const scope = JSON.stringify([accountId, generation]);
  const force = useRef<{ scope: string } | null>(null);
  const active = supported && ready && enabled;
  const query = useQuery({
    queryKey: [...managedAccountKeys.all, "devin-model-catalog", accountId, generation],
    enabled: active,
    queryFn: ({ signal }) => providersApi.fetchDevinAccountModels({
      accountId, authIdentityGeneration: generation!,
    }, force.current?.scope === scope, signal),
    staleTime: CATALOG_TTL_MS,
    refetchInterval: ({ state }) => {
      if (!active || state.status !== "success") return false;
      if (state.data?.stale) return 30_000;
      const observed = state.data?.fetchedAtMs ?? state.dataUpdatedAt;
      return Math.max(15_000, observed + CATALOG_TTL_MS - Date.now());
    },
    gcTime: 0,
    retry: false,
  });
  return {
    supported, ready, data: query.data, error: query.error, isFetching: query.isFetching,
    refresh: async () => {
      if (!active || query.isFetching) return;
      const pending = { scope };
      force.current = pending;
      try {
        await query.refetch();
      } finally {
        if (force.current === pending) force.current = null;
      }
    },
  };
}

export type DevinModelCatalogControl = ReturnType<typeof useDevinModelCatalog>;

export function DevinModelInput({ catalog, ...input }: ModelInputProps & {
  catalog: DevinModelCatalogControl;
}) {
  const { t } = useTranslation();
  const { data } = catalog;
  const cached = data?.stale && data.source === "devin_cached_model_configs" && data.fetchedAtMs != null;
  const models = catalog.error || (data?.stale && !cached) ? [] : data?.models ?? [];
  const status = !catalog.ready ? t("devinOauth.models.selectAccount")
    : catalog.isFetching ? t("devinOauth.models.loading")
    : catalog.error ? t("devinOauth.models.failed", { message: catalog.error.message })
    : cached ? t("devinOauth.models.cached", { time: new Date(data.fetchedAtMs!).toLocaleString() })
    : data?.stale ? t("devinOauth.models.unavailable")
    : data && !models.length ? t("devinOauth.models.empty")
    : data?.fetchedAtMs != null ? t("devinOauth.models.updated", { time: new Date(data.fetchedAtMs).toLocaleTimeString() })
    : undefined;

  const healthy = catalog.ready && !catalog.isFetching && !catalog.error && !data?.stale && models.length > 0;
  return (
    <EditableModelInput details={healthy ? status : undefined} {...input} ready={catalog.ready} isFetching={catalog.isFetching} refresh={catalog.refresh}
      labels={{
        choose: t("devinOauth.models.choose"), search: t("devinOauth.models.search"),
        refresh: t("devinOauth.models.refresh"), noMatch: t("devinOauth.models.noMatch"),
      }}
      options={models.map(({ id, displayName, effort }) => ({
        id,
        name: effort ? `${displayName} · ${effort}` : displayName,
      }))}>
      {!healthy && status && <p role="status" className="text-xs text-muted-foreground">{status}</p>}
    </EditableModelInput>
  );
}
