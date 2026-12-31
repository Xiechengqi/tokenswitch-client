import { useRef } from "react";
import { skipToken, useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { providersApi, type OAuthModelMenu, type OAuthModelMenuItem, type OAuthModelMenuScope } from "@/lib/api/providers";
import { managedAccountKeys } from "@/lib/query/accounts";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { EditableModelInput, type ModelInputProps, type ModelOption } from "./EditableModelInput";

export function useOAuthModelMenu(scope: OAuthModelMenuScope | null) {
  const scopeKey = JSON.stringify(scope);
  const force = useRef<string | null>(null);
  const query = useQuery({
    queryKey: [...managedAccountKeys.all, "oauth-model-menu", scope],
    queryFn: scope ? ({ signal }) => providersApi.fetchOAuthModelMenu(scope, force.current === scopeKey, signal) : skipToken,
    staleTime: 60_000,
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
  });
  return {
    ready: scope !== null,
    data: query.error ? undefined : query.data,
    error: query.isError,
    isFetching: query.isFetching,
    refresh: async () => {
      if (!scope || query.isFetching) return;
      force.current = scopeKey;
      try { await query.refetch(); } finally {
        if (force.current === scopeKey) force.current = null;
      }
    },
  };
}

export type OAuthModelMenuControl = ReturnType<typeof useOAuthModelMenu>;

export interface OAuthModelInputCatalog {
  control: OAuthModelMenuControl;
  apps: readonly CoreProviderApp[];
  purpose: "fixed" | "test";
}

function candidateRows(data: OAuthModelMenu, { apps, purpose }: OAuthModelInputCatalog) {
  const [first, ...rest] = apps;
  const available = first ? data.apps[first]?.[purpose] ?? [] : [];
  const allowedByEveryApp = rest.map((app) => new Set(data.apps[app]?.[purpose]?.map((item) => item.upstreamModel)));
  return available.filter((item) => allowedByEveryApp.every((values) => values.has(item.upstreamModel)));
}

export function OAuthUpstreamModelInput({ catalog, ...input }: ModelInputProps & { catalog: OAuthModelInputCatalog }) {
  const { t } = useTranslation();
  const { control, apps } = catalog;
  const data = control.data;
  const rows = data ? candidateRows(data, catalog) : [];
  const diagnostic = apps[0] && data?.apps[apps[0]]?.diagnostic || [];
  const accountValues = new Set(rows.map((row) => row.upstreamModel));
  const suggestions = data?.suggestions.filter((row) => !accountValues.has(row.upstreamModel)) ?? [];
  const option = (row: OAuthModelMenuItem, detail?: string, disabled?: boolean): ModelOption => ({
    id: row.id, value: row.upstreamModel, name: row.displayName || row.id, disabled,
    detail: [
      detail || (row.id !== row.upstreamModel ? t("savedModels.route", { model: row.upstreamModel }) : undefined),
      row.reasoningEfforts?.join(" / "),
      row.rateMultiplier != null ? [`×${row.rateMultiplier}`, row.rateUnit].filter(Boolean).join(" ") : undefined,
    ].filter(Boolean).join(" · ") || undefined,
    badge: row.upstreamDefault ? <span className="text-xs text-muted-foreground">{t("oauthModelMenu.upstreamDefault")}</span> : undefined,
  });
  const options = [
    ...rows.map((row) => option(row, row.note === "plan_unverified" ? t("oauthModelMenu.planUnverified")
      : row.note === "reference" ? t("savedModels.reference")
      : data?.source === "claude_oauth_models" ? t("oauthModelMenu.entitlementUnverified") : undefined, data?.status === "stale")),
    ...diagnostic.map((row) => option(row, t("oauthModelMenu.directoryOnly"), true)),
    ...suggestions.map((row) => option(row, t("oauthModelMenu.builtin"))),
  ];
  const selected = input.value.trim();
  const missing = selected && rows.length > 0 && data?.status === "ready"
    && !accountValues.has(selected) && !suggestions.some((row) => row.upstreamModel === selected);
  const suggestionCatalog = data?.suggestionCatalog;
  const builtInVersion = suggestions.length && suggestionCatalog
    ? `Claude Code ${suggestionCatalog.claudeCodeVersion} · ${new Date(suggestionCatalog.fetchedAtMs).toLocaleDateString()}`
    : null;
  const healthy = control.ready && !control.isFetching && !control.error && data?.status === "ready" && rows.length > 0;
  const status = !input.disabled && (
    <div role="status" className="text-xs text-muted-foreground">
      {!control.ready ? t("buddyModels.selectAccount") : control.isFetching ? t("buddyModels.loading")
        : control.error ? t("oauthModelMenu.unavailable") : data ? <>
          {t(data.status === "ready" && !rows.length ? "oauthModelMenu.noCandidate" : `oauthModelMenu.${data.status}`)}
          {data.fetchedAtMs != null && <> · {new Date(data.fetchedAtMs).toLocaleString()}</>}
          {builtInVersion && (data.status === "suggestions"
            ? <> · {builtInVersion}</>
            : <span className="block">{t("oauthModelMenu.builtin")} · {builtInVersion}</span>)}
        </> : null}
    </div>
  );
  return <EditableModelInput {...input} ready={control.ready} isFetching={control.isFetching} refresh={control.refresh}
    labels={{ choose: t("buddyModels.choose"), search: t("buddyModels.search"), refresh: t("buddyModels.refresh"), noMatch: t("buddyModels.noMatch") }}
    details={healthy && status} options={options}>
    {!healthy && status}
    {!input.disabled && missing && <p role="status" className="text-xs text-amber-700 dark:text-amber-400">{t("oauthModelMenu.keepCurrent")}</p>}
  </EditableModelInput>;
}
