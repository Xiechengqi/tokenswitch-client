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
  const [search, setSearch] = useState("");
  const [pasteError, setPasteError] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [catalogOpened, setCatalogOpened] = useState(false);
  const mode = value?.mode ?? "denylist";
  const models = value?.models ?? [];
  const input = value?.input ?? "";
  const catalogs = useQueries({
    queries: (savedScopes ?? []).map((scope) => ({
      queryKey: ["request-filter-model-menu", scope],
      queryFn: ({ signal }: { signal: AbortSignal }) => providersApi.fetchSavedModels(scope, signal),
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
  const pending = id && !models.includes(id);
  const invalid = !!id && (!validRequestModelId(id) || (!!pending && models.length >= 100));
  const canAdd = pending && !invalid;
  const options = [...available].filter(
    (item) => validRequestModelId(item) && item.toLowerCase().includes(search.trim().toLowerCase()),
  );
  function add() {
    if (!canAdd) return;
    setPasteError(false);
    onChange({ mode, models: [...models, id].sort() });
  }
  function toggle(item: string) {
    const selected = models.includes(item);
    const next = selected ? models.filter((model) => model !== item) : [...models, item].sort();
    onChange({ mode, models: next, input: item === id ? "" : input });
    setPasteError(false);
  }
  function openCandidates() {
    setExpanded(true);
    setCatalogOpened(true);
  }
  return (
    <div className="grid w-full min-w-0 basis-full grid-cols-1 gap-2 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-2 text-sm">
        <span>{t("providerBundle.requestFilter")}</span>
        <Tabs
          value={mode}
          onValueChange={(next) => {
            if (next === "denylist" || next === "allowlist") onChange({ ...value, mode: next, models });
          }}
        >
          <TabsList aria-label={t("providerBundle.requestFilter")} className="h-9 border bg-muted/40 p-1">
            {(["denylist", "allowlist"] as const).map((option) => (
              <TabsTrigger
                key={option}
                value={option}
                className="h-7 min-w-0 rounded-sm px-3 text-xs focus-visible:ring-inset focus-visible:ring-offset-0 data-[state=inactive]:enabled:opacity-100 data-[state=active]:bg-background data-[state=active]:font-semibold data-[state=active]:text-foreground"
              >
                {t("providerBundle.filter_" + option)}
              </TabsTrigger>
            ))}
          </TabsList>
        </Tabs>
        {!models.length && !id && (
          <span className="text-xs text-muted-foreground">{t("providerBundle.filter_off")}</span>
        )}
      </div>
      {(models.length > 0 || id) && (
        <p className="text-xs text-muted-foreground" role="status">
          {t("providerEdit.effect_" + mode)}
        </p>
      )}
      <div className="flex min-w-0 items-center gap-2">
        <Input
          type="search"
          className="min-w-0"
          aria-label={t("providerEdit.searchModels")}
          placeholder={t("providerEdit.searchModels")}
          value={search}
          aria-controls={expanded ? list : undefined}
          onFocus={openCandidates}
          onClick={openCandidates}
          onKeyDown={(e) => {
            if (e.key === "Escape" && expanded) {
              e.preventDefault();
              e.stopPropagation();
              setExpanded(false);
            }
          }}
          onChange={(e) => {
            setSearch(e.target.value);
            openCandidates();
          }}
        />
        <Button
          type="button"
          variant="outline"
          size="sm"
          aria-expanded={expanded}
          onClick={() => (expanded ? setExpanded(false) : openCandidates())}
        >
          {t(expanded ? "providerEdit.hide" : "providerEdit.browse")}
        </Button>
      </div>
      {expanded && (
        <div
          id={list}
          role="group"
          aria-label={t("providerEdit.searchModels")}
          className="flex max-h-44 min-w-0 flex-wrap gap-1 overflow-y-auto rounded-md border border-input p-2"
        >
          {options.map((item) => (
            <button
              type="button"
              key={item}
              aria-pressed={models.includes(item)}
              className="max-w-full rounded-md border border-input px-2 py-1 text-left text-xs hover:bg-muted focus-visible:outline-offset-[-2px] disabled:opacity-50 aria-pressed:border-primary aria-pressed:bg-primary/10"
              disabled={!models.includes(item) && item !== id && models.length + (pending ? 1 : 0) >= 100}
              onClick={() => toggle(item)}
            >
              {models.includes(item) && <span aria-hidden="true">✓ </span>}
              {item}
            </button>
          ))}
          {!options.length && (
            <span role="status" className="text-xs text-muted-foreground">
              {t(
                catalogs.some((c) => c.isFetching)
                  ? "providerEdit.loadingModels"
                  : catalogs.some((c) => c.isError)
                    ? "providerEdit.modelLoadFailed"
                    : "providerEdit.emptyModels",
              )}
            </span>
          )}
        </div>
      )}
      <div className="flex min-w-0 items-center gap-2">
        <Input
          id={fieldId}
          className="min-w-0 focus-visible:ring-inset focus-visible:ring-offset-0"
          aria-invalid={invalid}
          aria-describedby={list + (invalid ? "-error" : "-hint")}
          onPaste={(event) => {
            const text = event.clipboardData.getData("text");
            if (!/[,，\r\n]/.test(text)) return;
            event.preventDefault();
            const ids = text
              .split(/[,，\r\n]+/)
              .map((item) => item.trim())
              .filter(Boolean);
            const all = [...new Set([...models, ...(id ? [id] : []), ...ids])];
            if (!ids.length || all.length > 100 || !all.every(validRequestModelId)) {
              setPasteError(true);
              return;
            }
            setPasteError(false);
            onChange({ mode, models: all.sort() });
          }}
          onFocus={() => setCatalogOpened(true)}
          value={input}
          placeholder={t("providerBundle.requestModelId")}
          aria-label={t("providerBundle.requestModelId")}
          onChange={(event) => {
            setPasteError(false);
            onChange({ mode, models, input: event.target.value });
          }}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              add();
            }
          }}
        />
        <Button type="button" variant="outline" disabled={!canAdd} onClick={add}>
          {t("providerBundle.addModelId")}
        </Button>
      </div>
      <p id={list + "-hint"} className="text-xs text-muted-foreground">
        {t("providerEdit.pasteHint")}
      </p>
      {canAdd && (
        <div className="flex flex-wrap items-center gap-2 text-xs" role="status">
          <span className="min-w-0">{t("providerEdit.pendingId", { model: id })}</span>
          <Button type="button" variant="outline" size="sm" onClick={() => onChange({ mode, models })}>
            {t("common.cancel")}
          </Button>
        </div>
      )}
      {models.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          <span>{t("providerEdit.modelCount", { count: models.length })}</span>
          {models.length === 1 && !pending && <span>{t("providerEdit.lastModel")}</span>}
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => {
              setPasteError(false);
              onChange({ mode, models: [] });
            }}
          >
            {t("providerEdit.clearModels")}
          </Button>
        </div>
      )}
      <div className="flex min-w-0 flex-wrap gap-2">
        {models.map((model) => (
          <Button
            type="button"
            size="sm"
            variant="secondary"
            key={model}
            className="h-auto max-w-full whitespace-normal break-all"
            aria-label={t("providerBundle.removeModelId", { model })}
            onClick={() => toggle(model)}
          >
            {model} ×
          </Button>
        ))}
      </div>
      {(pasteError || invalid) && (
        <p id={list + "-error"} role="status" className="text-sm text-destructive">
          {t("providerBundle.validation.requestFilterInvalid")}
        </p>
      )}
    </div>
  );
}
