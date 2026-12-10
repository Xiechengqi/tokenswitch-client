import { useId } from "react";
import { useQueries } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { providersApi, type SavedModelScope } from "@/lib/api/providers";
import { validRequestModelId, type DraftRequestModelFilter } from "./bundleDraft";

export function RequestModelFilterEditor({
  value,
  onChange,
  candidates,
  savedScopes,
}: {
  value?: DraftRequestModelFilter;
  onChange: (filter?: DraftRequestModelFilter) => void;
  candidates: string[];
  savedScopes?: SavedModelScope[];
}) {
  const { t } = useTranslation();
  const list = useId();
  const input = value?.input ?? "";
  const catalogs = useQueries({
    queries: (value ? (savedScopes ?? []) : []).map((scope) => ({
      queryKey: ["request-filter-model-menu", scope],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        providersApi.fetchSavedModels(scope, signal),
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
    value && validRequestModelId(id) && !value.models.includes(id) && value.models.length < 100;
  function add() {
    if (!canAdd || !value) return;
    onChange({ mode: value.mode, models: [...value.models, id].sort() });
  }
  return (
    <div className="grid min-w-0 basis-full gap-2">
      <label className="flex items-center gap-2 text-sm">
        {t("providerBundle.requestFilter")}
        <select
          className="rounded-md border border-input bg-background px-2 py-1"
          value={value?.mode ?? "off"}
          onChange={(event) => {
            const mode = event.target.value;
            onChange(
              mode === "allowlist" || mode === "denylist"
                ? { ...value, mode, models: value?.models ?? [] }
                : undefined,
            );
          }}
        >
          {(["off", "allowlist", "denylist"] as const).map((mode) => (
            <option key={mode} value={mode}>
              {t("providerBundle.filter_" + mode)}
            </option>
          ))}
        </select>
      </label>
      {value && (
        <>
          <div className="flex gap-2">
            <Input
              list={list}
              value={input}
              placeholder={t("providerBundle.requestModelId")}
              aria-label={t("providerBundle.requestModelId")}
              onChange={(event) => onChange({ ...value, input: event.target.value })}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  add();
                }
              }}
            />
            <datalist id={list}>
              {[...available]
                .filter((item) => !value.models.includes(item))
                .map((item) => (
                  <option key={item} value={item} />
                ))}
            </datalist>
            <Button type="button" variant="outline" disabled={!canAdd} onClick={add}>
              {t("providerBundle.addModelId")}
            </Button>
          </div>
          <div className="flex flex-wrap gap-2">
            {value.models.map((model) => (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                key={model}
                className="h-auto max-w-full whitespace-normal break-all"
                aria-label={t("providerBundle.removeModelId", { model })}
                onClick={() =>
                  onChange({ ...value, models: value.models.filter((item) => item !== model) })
                }
              >
                {model} ×
              </Button>
            ))}
          </div>
          {((value.mode === "allowlist" && !value.models.length && !id) ||
            (id && !validRequestModelId(id))) && (
            <p role="status" className="text-sm text-amber-700">
              {t("providerBundle.validation.requestFilterInvalid")}
            </p>
          )}
        </>
      )}
    </div>
  );
}
