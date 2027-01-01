import { useQueries } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { providersApi, type ProviderDraftCheckModel, type SavedModelScope, type SavedProviderModels } from "@/lib/api/providers";
import { managedAccountKeys } from "@/lib/query/accounts";
import { APP_LABELS } from "./bundleApps";
import { EditableModelInput, type ModelInputProps } from "./EditableModelInput";

export function useSavedModelQueries(scopes: SavedModelScope[], enabled: boolean) {
  return useQueries({
    queries: scopes.map((scope) => ({
      queryKey: [...managedAccountKeys.all, "saved-provider-models", scope],
      queryFn: ({ signal }: { signal: AbortSignal }) => providersApi.fetchSavedModels(scope, signal),
      enabled,
      staleTime: 60_000,
      gcTime: 0,
      retry: false,
      refetchOnWindowFocus: false,
    })),
  });
}

export function SavedModelSources({ catalogs }: { catalogs: SavedProviderModels[] }) {
  const { t } = useTranslation();
  const first = catalogs[0];
  if (!first) return null;
  const time = (catalog: SavedProviderModels) =>
    catalog.fetchedAtMs != null ? new Date(catalog.fetchedAtMs).toLocaleString() : "";
  const firstTime = time(first);
  if (catalogs.every((c) => !c.stale && c.source === first.source && time(c) === firstTime)) {
    if (firstTime)
      return <span className="block text-xs text-muted-foreground">
        {t("savedModels.updated", { time: firstTime })}
      </span>;
    return <SavedModelSource catalog={first} shared />;
  }
  return <>{catalogs.map((catalog, i) => <SavedModelSource key={i} catalog={catalog} />)}</>;
}

function SavedModelSource({ catalog, shared }: { catalog: SavedProviderModels; shared?: boolean }) {
  const { t } = useTranslation();
  const time = catalog.fetchedAtMs != null ? new Date(catalog.fetchedAtMs).toLocaleString() : "";
  const source = catalog.source === "registry_coding_plan" ? t("savedModels.plan")
    : catalog.source === "bedrock_region" ? t("savedModels.region")
    : ["upstream", "upstream_coding_plan"].includes(catalog.source) ? t("savedModels.upstream")
    : t("savedModels.source", { source: catalog.source });
  return <span className="block text-xs text-muted-foreground">
    {!shared && catalog.scope?.app && <>{APP_LABELS[catalog.scope.app]} · </>}{source}
    {time && <> · {catalog.stale ? t("buddyModels.stale", { time }) : time}</>}
  </span>;
}

export function SavedUpstreamModelInput({ scopes, checked, ...input }: ModelInputProps & {
  scopes: SavedModelScope[];
  /** From a check of the unsaved connection, used until there is a saved one. */
  checked?: ProviderDraftCheckModel[];
}) {
  const { t } = useTranslation();
  const queries = useSavedModelQueries(scopes, !input.disabled);
  const error = queries.find((q) => q.error)?.error;
  const catalogs = queries.flatMap((q) => q.data && !q.error ? [q.data] : []);
  const complete = scopes.length > 0 && catalogs.length === scopes.length;
  const fetching = queries.some((q) => q.isFetching);
  const stale = catalogs.some((c) => c.stale);
  // A global fixed value must be the same wire ID on every enabled Surface.
  const other = catalogs.slice(1).map((c) => new Map(c.models.map((row) => [row.upstreamModel, row])));
  const models = complete ? catalogs[0].models.filter((m) => other.every((rows) => rows.has(m.upstreamModel))) : [];
  const fromCheck = !scopes.length && !!checked?.length;
  const status = !input.disabled && <div role="status" className="text-xs text-muted-foreground">
    {fromCheck ? t("providerSetup.fromCheck", { count: checked!.length }) : !scopes.length ? t("savedModels.saveBinding") : fetching ? t("buddyModels.loading")
      : error ? t("buddyModels.failed", { message: error.message })
      : complete && <>
        <SavedModelSources catalogs={catalogs} />
        {!models.length && t(catalogs.length > 1 ? "oauthModelMenu.noCandidate" : "savedModels.empty")}
      </>}
  </div>;
  return <EditableModelInput {...input} ready={Boolean(scopes.length) || fromCheck} isFetching={fetching}
    refresh={fromCheck ? undefined : () => Promise.all(queries.map((q) => q.refetch()))}
    labels={{ choose: t("buddyModels.choose"), search: t("buddyModels.search"), refresh: t("buddyModels.refresh"), noMatch: t("buddyModels.noMatch") }}
    options={fromCheck ? checked!.map((model) => ({
      id: model.id, value: model.upstreamModel, name: model.displayName || model.id,
      detail: model.id !== model.upstreamModel ? t("savedModels.route", { model: model.upstreamModel }) : undefined,
    })) : models.map((model) => ({
      id: model.id, value: model.upstreamModel, name: model.displayName || model.id,
      disabled: stale || fetching,
      detail: [model.id !== model.upstreamModel && t("savedModels.route", { model: model.upstreamModel }),
        (model.capabilitiesUnverified || other.some((rows) => rows.get(model.upstreamModel)?.capabilitiesUnverified)) && t("savedModels.unknown")].filter(Boolean).join(" · "),
    }))}>
    {status}
  </EditableModelInput>;
}
