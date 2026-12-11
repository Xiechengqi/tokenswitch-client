import { useId, useState } from "react";
import { useQueries } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Input } from "@/components/ui/input";
import { providersApi, type SavedModelScope } from "@/lib/api/providers";
import { validRequestModelId, type DraftRequestModelFilter } from "./bundleDraft";

export function RequestModelFilterEditor({
  id: fieldId,
  value,
  onChange,
  candidates,
  savedScopes,
}: {
  id?: string;
  value?: DraftRequestModelFilter;
  onChange: (filter?: DraftRequestModelFilter) => void;
  candidates: string[];
  savedScopes?: SavedModelScope[];
}) {
  const { t } = useTranslation();
  const list = useId();
  const [catalogOpened, setCatalogOpened] = useState(false);
  const mode = value?.mode ?? "denylist";
  const models = value?.models ?? [];
  const input = value?.input ?? "";
  const catalogs = useQueries({
    queries: (savedScopes ?? []).map((scope) => ({
      queryKey: ["request-filter-model-menu", scope],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        providersApi.fetchSavedModels(scope, signal),
      enabled: catalogOpened || models.length > 0,
      staleTime: 60_000,
      gcTime: 0,
      retry: false,
      refetchOnWindowFocus: false,
    })),
  });
  const available = new Set([
    ...candidates,
    ...catalogs.flatMap((query) => query.data?.models.map((row) => row.id) ?? []),
  ]);
  const id = input.trim();
  const canAdd =
    validRequestModelId(id) && !models.includes(id) && models.length < 100;
  function add() {
    if (!canAdd) return;
    onChange({ mode, models: [...models, id].sort() });
  }
  return (
    <div className="grid min-w-0 basis-full gap-2">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <span>{t("providerBundle.requestFilter")}</span>
        <Tabs value={mode} onValueChange={(next) => {
          if (next === "denylist" || next === "allowlist") onChange({ ...value, mode: next, models });
        }}>
          <TabsList aria-label={t("providerBundle.requestFilter")} className="h-9 border bg-muted/40 p-1">
            {(["denylist", "allowlist"] as const).map((option) => (
              <TabsTrigger key={option} value={option}
                className="h-7 min-w-0 rounded-sm px-3 text-xs focus-visible:ring-inset focus-visible:ring-offset-0 data-[state=inactive]:enabled:opacity-100 data-[state=active]:bg-background data-[state=active]:font-semibold data-[state=active]:text-foreground">
                {t("providerBundle.filter_" + option)}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        {!models.length && !id && <span className="text-xs text-muted-foreground">{t("providerBundle.filter_off")}</span>}
      </div>
      <div className="flex gap-2">
        <Input
          id={fieldId}
          className="min-w-0 focus-visible:ring-inset focus-visible:ring-offset-0"
          list={list}
          onFocus={() => setCatalogOpened(true)}
          value={input}
          placeholder={t("providerBundle.requestModelId")}
          aria-label={t("providerBundle.requestModelId")}
          onChange={(event) => onChange({ mode, models, input: event.target.value })}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              add();
            }
          }}
        />
        <datalist id={list}>
          {[...available]
            .filter((item) => !models.includes(item))
            .map((item) => (
              <option key={item} value={item} />
            ))}
        </datalist>
        <Button type="button" variant="outline" disabled={!canAdd} onClick={add}>
          {t("providerBundle.addModelId")}
        </Button>
      </div>
      <div className="flex flex-wrap gap-2">
        {models.map((model) => (
          <Button
            type="button"
            size="sm"
            variant="secondary"
            key={model}
            className="h-auto max-w-full whitespace-normal break-all"
            aria-label={t("providerBundle.removeModelId", { model })}
            onClick={() =>
              onChange({ ...value, mode, models: models.filter((item) => item !== model) })
            }
          >
            {model} ×
          </Button>
        ))}
      </div>
      {(id && !validRequestModelId(id)) && (
        <p role="status" className="text-sm text-amber-700">
          {t("providerBundle.validation.requestFilterInvalid")}
        </p>
      )}
    </div>
  );
}
