import { useId, useLayoutEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { SavedModelScope } from "@/lib/api/providers";
import { SavedModelSources, useSavedModelQueries } from "./SavedModelSelector";
import { validRequestModelId, type DraftRequestModelFilter } from "./bundleDraft";

export function RequestModelFilterEditor({
  id: fieldId,
  value,
  onChange,
  candidates,
  savedScopes,
  loading,
  failed,
}: {
  id: string;
  value: DraftRequestModelFilter;
  onChange: (filter: DraftRequestModelFilter) => void;
  candidates: string[];
  savedScopes: SavedModelScope[];
  loading: boolean;
  failed: boolean;
}) {
  const { t } = useTranslation();
  const list = useId();
  const [pasteError, setPasteError] = useState(false);
  const { mode, models } = value;
  const input = value.search ?? value.input ?? "";
  const queries = useSavedModelQueries(savedScopes, true);
  const catalogs = queries.flatMap((query) => query.data && !query.error ? [query.data] : []);
  const available = new Set([
    ...candidates,
    ...catalogs.flatMap((catalog) => catalog.stale ? [] : catalog.models.map((row) => row.id)),
  ]);
  const id = input.trim();
  const candidatesById = [...available].filter(validRequestModelId);
  const options = candidatesById.filter((item) => item.toLowerCase().includes(id.toLowerCase()));
  const searching = value.search != null || (!!id && options.length > 0);
  // A late catalog can turn a pending ID into a search, never the reverse.
  // Commit that change before the user can save what is shown here.
  useLayoutEffect(() => {
    if (searching && value.input) onChange({ ...value, search: value.input, input: undefined });
  }, [searching, value, onChange]);

  const pending = !searching && !!id && !models.includes(id);
  const invalid = pending && (!validRequestModelId(id) || models.length >= 100);
  const canAdd = pending && !invalid;
  const empty = !models.length && !pending;
  const problem = invalid || pasteError || (empty && value.showEmptyError);
  const message = [
    (invalid || pasteError) && t("providerBundle.validation.requestFilterInvalid"),
    empty && t("providerBundle.validation.requestFilterEmpty"),
  ].filter(Boolean).join(" ");
  const status = loading || queries.some((q) => q.isFetching) ? "providerEdit.loadingModels"
    : failed || queries.some((q) => q.isError) ? "providerEdit.modelLoadFailed"
    : !options.length ? "providerEdit.emptyModels" : undefined;

  function update(next: string[], text = "", search = false) {
    setPasteError(false);
    onChange({
      mode, models: next,
      search: search ? text : undefined,
      input: search ? undefined : text,
      showEmptyError: value.showEmptyError || (models.length > 0 && !next.length),
    });
  }
  function toggle(item: string) {
    update(models.includes(item) ? models.filter((model) => model !== item) : [...models, item].sort(),
      searching ? input : "", searching);
  }
  return (
    <div className="grid min-w-0 grid-cols-1 gap-2 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-2 text-xs">
        <span role="status">{t("providerEdit.modelCount", { count: models.length })}</span>
        {models.length > 0 && (
          <Button type="button" variant="outline" size="sm" onClick={() => update([])}>
            {t("providerEdit.clearModels")}
          </Button>
        )}
        {models.map((model) => (
          <Button
            type="button"
            size="sm"
            variant="secondary"
            key={model}
            className="h-auto max-w-full whitespace-normal break-all"
            aria-label={t("providerBundle.removeModelId", { model })}
            onClick={() => update(models.filter((item) => item !== model), !searching && id === model ? "" : input, searching)}
          >
            {model} ×
          </Button>
        ))}
      </div>
      <Input
        id={fieldId}
        type="search"
        className="min-w-0 focus-visible:ring-inset focus-visible:ring-offset-0"
        aria-invalid={problem || undefined}
        aria-controls={list}
        aria-describedby={list + (message ? "-message" : "-hint")}
        onPaste={(event) => {
          const text = event.clipboardData.getData("text");
          if (!/[,，\r\n]/.test(text)) return;
          event.preventDefault();
          const ids = text.split(/[,，\r\n]+/).map((item) => item.trim()).filter(Boolean);
          const all = [...new Set([...models, ...(pending ? [id] : []), ...ids])];
          if (!ids.length || all.length > 100 || !all.every(validRequestModelId)) {
            setPasteError(true);
            if (empty) onChange({ ...value, showEmptyError: true });
            return;
          }
          update(all.sort());
        }}
        value={input}
        placeholder={t("providerBundle.requestModelId")}
        aria-label={t("providerBundle.requestModelId")}
        onChange={(event) => {
          const text = event.target.value;
          const query = text.trim().toLowerCase();
          update(models, text, !!query && candidatesById.some((item) => item.toLowerCase().includes(query)));
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) {
            event.preventDefault();
            if (canAdd || (options.includes(id) && !models.includes(id) && models.length < 100)) toggle(id);
          }
        }}
      />
      {message && (
        <p id={list + "-message"} role={problem ? "alert" : "status"}
          className={problem ? "text-sm text-destructive" : "text-xs text-muted-foreground"}>
          {message}
        </p>
      )}
      <p id={list + "-hint"} className="text-xs text-muted-foreground">{t("providerEdit.pasteHint")}</p>
      {canAdd && (
        <div className="flex flex-wrap items-center gap-2 text-xs" role="status">
          <span className="min-w-0">{t("providerEdit.pendingId", { model: id })}</span>
          <Button type="button" variant="outline" size="sm" onClick={() => update(models)}>
            {t("common.cancel")}
          </Button>
        </div>
      )}
      <SavedModelSources catalogs={catalogs} />
      <div
        id={list}
        role="group"
        aria-label={t("providerBundle.requestModelId")}
        className="grid max-h-48 min-w-0 grid-cols-1 gap-1 overflow-y-auto rounded-md border border-input bg-background p-1"
      >
        {status && <span role="status" className="p-1 text-xs text-muted-foreground">{t(status)}</span>}
        {options.map((item) => (
          <button
            type="button"
            key={item}
            aria-pressed={models.includes(item)}
            className="flex min-w-0 items-center gap-2 rounded px-2 py-1.5 text-left text-xs hover:bg-muted focus-visible:outline-offset-[-2px] disabled:opacity-50 aria-pressed:bg-primary/10"
            disabled={!models.includes(item) && models.length >= 100}
            onClick={() => toggle(item)}
          >
            <span aria-hidden="true" className="size-4 shrink-0 rounded border border-input text-center">
              {models.includes(item) && "✓"}
            </span>
            <span className="min-w-0">{item}</span>
          </button>
        ))}
        {canAdd && (
          <button
            type="button"
            className="rounded px-2 py-1.5 text-left text-sm font-medium text-primary hover:bg-muted focus-visible:outline-offset-[-2px]"
            onClick={() => toggle(id)}
          >
            {t("providerBundle.addModelId", { model: id })}
          </button>
        )}
      </div>
    </div>
  );
}
