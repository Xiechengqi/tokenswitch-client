import { type MutableRefObject, useEffect, useId, useMemo, useRef, useState } from "react";
import { Activity, BarChart3, Bot, LayoutGrid, ListFilter, RefreshCw, Share2, SlidersHorizontal, X } from "lucide-react";
import { useIsFetching } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { ProviderIcon } from "@/components/ProviderIcon";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { useUsageEventBridge } from "@/hooks/useUsageEventBridge";
import { agentClientLabel } from "@/lib/agentClients";
import { usageKeys, useShareUsage, useUsageFacets } from "@/lib/query/usage";
import { getUsageRangePresetLabel, resolveUsageRange } from "@/lib/usageRange";
import { cn } from "@/lib/utils";
import {
  BLOCK_REASONS,
  SERVICE_FAILURE_REASONS,
  USAGE_APPS,
  type UsageApp,
  type UsageAppFilter,
  type UsageFilters,
  type UsageEntry,
  type UsageRangeSelection,
} from "@/types/usage";
import { ClientStatsTable } from "./ClientStatsTable";
import { usageLabels, usageModel, getLocaleFromLanguage } from "./format";
import { ModelStatsTable } from "./ModelStatsTable";
import { ProviderStatsTable } from "./ProviderStatsTable";
import { RequestLogTable } from "./RequestLogTable";
import { groupShareUsage } from "./shareUsage";
import { ShareUsageTable } from "./ShareUsageTable";
import { UsageDateRangePicker } from "./UsageDateRangePicker";
import { UsageHero } from "./UsageHero";
import { UsageTrendChart } from "./UsageTrendChart";

const APP_ICONS: Record<UsageApp, string> = { claude: "claude", codex: "openai", gemini: "gemini" };
const ALL = "__all__";
const REFRESH_INTERVALS = [0, 10_000, 30_000, 60_000] as const;

function encoded(value?: string | null) {
  return value ? `v:${value}` : ALL;
}

function decoded(value: string) {
  return value === ALL ? undefined : value.slice(2);
}

export interface UsageSelection extends UsageFilters {
  range: UsageRangeSelection;
  modelKey?: string;
  tab: string;
}

export function UsageDashboard({ initial, selection }: {
  initial?: UsageEntry;
  selection?: MutableRefObject<UsageSelection | undefined>;
}) {
  const start = selection?.current ?? initial;
  const { t, i18n } = useTranslation();
  const [range, setRange] = useState<UsageRangeSelection>(selection?.current?.range ?? { preset: initial ? "1d" : "today" });
  const [app, setApp] = useState<UsageAppFilter>(start?.app ?? "all");
  const [bundleId, setBundleId] = useState(start?.bundleId);
  const [shareId, setShareId] = useState(start?.shareId);
  const [userEmail, setUserEmail] = useState(selection?.current?.userEmail);
  const [modelKey, setModelKey] = useState(selection?.current?.modelKey);
  const [outcome, setOutcome] = useState<UsageFilters["outcome"]>(start?.outcome);
  const [failure, setFailure] = useState<UsageFilters["failure"]>(start?.failure);
  const [usageState, setUsageState] = useState(selection?.current?.usageState);
  const [tab, setTab] = useState(selection?.current?.tab ?? "requests");
  const [jump, setJump] = useState(0);
  const [clientFamily, setClientFamily] = useState(selection?.current?.clientFamily);
  const [more, setMore] = useState(false);
  const [refreshIntervalMs, setRefreshIntervalMs] = useState(30_000);

  const { delay, failed, refresh } = useUsageEventBridge(refreshIntervalMs);

  const parsedModel = useMemo(() => {
    if (!modelKey) return undefined;
    try {
      const [modelApp, actualModel] = JSON.parse(modelKey) as [UsageApp, string];
      return { app: modelApp, actualModel };
    } catch {
      return undefined;
    }
  }, [modelKey]);
  const filters = useMemo<UsageFilters>(() => ({
    app: app === "all" ? parsedModel?.app : app,
    bundleId,
    shareId,
    userEmail,
    actualModel: parsedModel?.actualModel,
    outcome,
    failure,
    usageState,
    clientFamily,
  }), [app, bundleId, clientFamily, failure, outcome, parsedModel, shareId, usageState, userEmail]);

  useEffect(() => {
    if (selection) selection.current = { ...filters, range, modelKey, tab };
  }, [filters, range, modelKey, tab, selection]);

  const facets = useUsageFacets({
    range,
    options: { dashboard: true },
  }).data?.data;
  const shares = useShareUsage({ range, filters, options: { dashboard: true } });
  const grouped = useMemo(() => groupShareUsage(shares.data?.data ?? []), [shares.data]);
  const report = { ...grouped, isLoading: shares.isLoading, isError: shares.isError };
  const serviceLabel = usageLabels(t, facets?.bundles ?? []);
  const shareLabel = usageLabels(t, facets?.shares ?? []);
  // Grouped rows use the normalized address, while the options keep the recorded spelling.
  const userOption = facets?.users.find(item => item.userEmail.toLowerCase() === userEmail?.toLowerCase())?.userEmail ?? userEmail;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");
  const resolvedRange = resolveUsageRange(range);
  const rangeLabel = range.preset === "custom"
    ? `${new Date(resolvedRange.startDate * 1_000).toLocaleString(locale)} - ${new Date(resolvedRange.endDate * 1_000).toLocaleString(locale)}`
    : getUsageRangePresetLabel(range.preset, t);
  const requestTableKey = JSON.stringify([range, filters, jump]);
  const records = useRef<HTMLDivElement>(null);
  const jumpKey = useRef(initial ? requestTableKey : null);
  const showRecords = (target: UsageFilters) => {
    setBundleId(target.bundleId ?? bundleId);
    setShareId(target.shareId ?? shareId);
    setUserEmail(target.userEmail ?? userEmail);
    setOutcome(target.outcome);
    setFailure(target.failure);
    if (target.usageState && !usageState) setUsageState(target.usageState);
    setTab("requests");
    setJump(value => value + 1);
    jumpKey.current = "next";
  };

  const changeResult = (value: string) => {
    const result = decoded(value);
    if (result === "failed" || result === "success" || result === "pending") {
      setOutcome(result);
      setFailure(undefined);
    } else {
      setOutcome(undefined);
      setFailure(result as UsageFilters["failure"]);
    }
    if (usageState === "missing_on_success") setUsageState(undefined);
  };

  const fetching = useIsFetching({ queryKey: usageKeys.dashboard });
  useEffect(() => {
    // Wait for the selected page and the cards above it to settle.
    if (jumpKey.current === "next") jumpKey.current = requestTableKey;
    if (jumpKey.current !== requestTableKey) {
      jumpKey.current = null;
      return;
    }
    if (fetching) return;
    const frame = requestAnimationFrame(() => {
      if (!jumpKey.current) return;
      jumpKey.current = null;
      records.current?.scrollIntoView?.({ block: "start", behavior: "instant" });
    });
    return () => cancelAnimationFrame(frame);
  }, [fetching, requestTableKey]);

  const changeApp = (next: UsageAppFilter) => {
    setApp(next);
    if (parsedModel && parsedModel.app !== next) setModelKey(undefined);
  };

  const changeModel = (value: string) => {
    const nextModelKey = decoded(value);
    setModelKey(nextModelKey);
    if (!nextModelKey) return;
    try {
      const [modelApp] = JSON.parse(nextModelKey) as [UsageApp, string];
      setApp(modelApp);
    } catch {
      setModelKey(undefined);
    }
  };

  const service = facets?.bundles.find(item => item.bundleId === bundleId);
  const share = facets?.shares.find(item => item.shareId === shareId);
  const models: { app: UsageApp; actualModel: string }[] = (facets?.models ?? []).filter(item => app === "all" || item.app === app);
  if (parsedModel && !models.some(item => item.app === parsedModel.app && item.actualModel === parsedModel.actualModel)) {
    models.push(parsedModel);
  }
  const states = new Set(["missing_on_success", ...(facets?.usageStates ?? []).map(item => item.value)]);
  if (usageState) states.add(usageState);
  const clients = new Set((facets?.clients ?? []).map(item => item.value));
  if (clientFamily) clients.add(clientFamily);
  const clientLabel = (value: string) => agentClientLabel(value, null, {
    unrecorded: t("usage.clientUnrecorded"), other: t("usage.clientOther"),
  });
  const refreshLabel = (value: number) => value === 0 ? t("usage.refreshOff") : t("usage.refreshSeconds", { seconds: value / 1000 });
  const refreshValue = t("usage.filterValue", { label: t("usage.refreshInterval"), value: refreshLabel(refreshIntervalMs) });
  const refreshHintId = useId();
  const refreshHint = refreshIntervalMs && delay > refreshIntervalMs
    ? t("usage.refreshSlower", { seconds: Math.ceil(delay / 1000) })
    : "";
  const refreshTitle = refreshHint ? `${refreshValue} · ${refreshHint}` : refreshValue;
  const results = [
    ...(["success", "pending"] as const).map(key => [key, t(`usage.outcomeValue.${key}`)]),
    ["failed", t("usage.allFailed")],
    ["service", t("usage.failureClass.service")],
    ...SERVICE_FAILURE_REASONS.map(key => [key, t(`usage.serviceFailure.${key}`)]),
    ["blocked", t("usage.failureClass.blocked")],
    ...BLOCK_REASONS.map(key => [key, t(`usage.blockReason.${key}`)]),
    ...(["stopped", "rejected", "unknown"] as const).map(key => [key, t(`usage.failureClass.${key}`)]),
  ];
  const chips = [
    { label: t("usage.share"), value: share ? shareLabel(share).text : shareId?.slice(0, 8), remove: () => setShareId(undefined) },
    { label: t("share.requestModel"), value: parsedModel && usageModel(t, parsedModel.actualModel), remove: () => changeModel(ALL) },
    { label: t("usage.outcome"), value: results.find(([key]) => key === (failure ?? outcome))?.[1], remove: () => changeResult(ALL) },
    { label: t("usage.usageStateLabel"), value: usageState && t(`usage.usageState.${usageState}`), remove: () => setUsageState(undefined) },
    { label: t("usage.client"), value: clientFamily && clientLabel(clientFamily), remove: () => setClientFamily(undefined) },
  ].filter(chip => chip.value);
  const clearFilters = () => {
    setApp("all");
    setBundleId(undefined);
    setUserEmail(undefined);
    for (const chip of chips) chip.remove();
  };

  return (
    <div className="min-w-0 max-w-full space-y-4 pb-8">
      <header className="flex w-full flex-wrap items-center gap-2">
        <UsageDateRangePicker selection={range} triggerLabel={rangeLabel} onApply={setRange} />
        <div className="flex h-9 items-center rounded-md border bg-background p-1">
          {(["all", ...USAGE_APPS] as UsageAppFilter[]).map((value) => {
            const label = value === "all" ? t("common.all", "全部") : t(`usage.appFilter.${value}`, value);
            return <button key={value} type="button" title={label} aria-label={label} aria-pressed={app === value} onClick={() => changeApp(value)} className={cn("flex h-7 min-w-8 items-center justify-center rounded px-2", app === value ? "bg-muted text-foreground" : "text-muted-foreground hover:text-foreground")}>
              {value === "all" ? <LayoutGrid className="h-4 w-4" /> : <ProviderIcon icon={APP_ICONS[value]} name={value} size={16} />}
            </button>;
          })}
        </div>

        <FilterSelect singleLine value={encoded(bundleId)} onChange={(value) => setBundleId(decoded(value))} placeholder={t("usage.allProviders", "所有服务")}>
          {bundleId && !service && <SelectItem value={encoded(bundleId)}>{bundleId.slice(0, 8)}</SelectItem>}
          {(facets?.bundles ?? []).map((item) => <SelectItem key={item.bundleId} value={encoded(item.bundleId)}>{serviceLabel(item).text}</SelectItem>)}
        </FilterSelect>
        <FilterSelect singleLine value={encoded(userOption)} onChange={(value) => setUserEmail(decoded(value))} placeholder={t("usage.allUsers", "所有用户")}>
          {userOption && !facets?.users.some(item => item.userEmail === userOption) && <SelectItem value={encoded(userOption)}>{userOption}</SelectItem>}
          {(facets?.users ?? []).map((item) => <SelectItem key={item.userEmail} value={encoded(item.userEmail)}>{item.userEmail}</SelectItem>)}
        </FilterSelect>
        <button type="button" aria-expanded={more} onClick={() => setMore(!more)}
          className="flex h-9 items-center gap-2 rounded-md border px-3 text-sm hover:bg-muted aria-expanded:bg-muted">
          <SlidersHorizontal className="size-4" />{t("usage.moreFilters")}
        </button>
        <Select value={String(refreshIntervalMs)} onValueChange={value => { setRefreshIntervalMs(Number(value)); refresh(); }}>
          <SelectTrigger className="h-9 w-fit gap-1 px-2" title={refreshTitle} aria-label={refreshTitle}>
            <RefreshCw className="size-4" aria-hidden />
          </SelectTrigger>
          <SelectContent aria-describedby={refreshHint ? refreshHintId : undefined}>
            {REFRESH_INTERVALS.map(value => <SelectItem key={value} value={String(value)}>{refreshLabel(value)}</SelectItem>)}
            {refreshHint && <p id={refreshHintId} className="max-w-[calc(100vw-2rem)] px-2 py-1.5 text-xs text-muted-foreground">{refreshHint}</p>}
          </SelectContent>
        </Select>
        {failed && <button type="button" className="text-sm text-primary hover:underline" disabled={!!fetching} onClick={refresh}>{t("common.retry")}</button>}
        {more && <div className="flex w-full flex-wrap gap-2">
          <FilterSelect value={encoded(shareId)} onChange={(value) => setShareId(decoded(value))} placeholder={t("usage.allShares", "所有分享")}>
            {shareId && !share && <SelectItem value={encoded(shareId)}>{shareId.slice(0, 8)}</SelectItem>}
            {(facets?.shares ?? []).map((item) => <SelectItem key={item.shareId} value={encoded(item.shareId)}>{shareLabel(item).text}</SelectItem>)}
          </FilterSelect>
          <FilterSelect value={modelKey ? encoded(modelKey) : ALL} onChange={changeModel} placeholder={t("usage.allModels", "所有模型")}>
            {models.map(item => {
              const key = JSON.stringify([item.app, item.actualModel]);
              return <SelectItem key={key} value={encoded(key)}>{t(`usage.appFilter.${item.app}`)} · {usageModel(t, item.actualModel)}</SelectItem>;
            })}
          </FilterSelect>
          <FilterSelect value={encoded(failure ?? outcome)} onChange={changeResult} placeholder={t("usage.allOutcomes", "所有结果")}>
            {results.map(([key, label]) => <SelectItem key={key} value={encoded(key)}>{label}</SelectItem>)}
          </FilterSelect>
          <FilterSelect value={encoded(usageState)} onChange={(value) => {
            const next = decoded(value) as UsageFilters["usageState"];
            setUsageState(next);
            if (next === "missing_on_success") {
              setOutcome("success");
              setFailure(undefined);
            }
          }} placeholder={t("usage.allUsageStates", "所有用量状态")}>
            {[...states].map(value => <SelectItem key={value} value={encoded(value)}>{t(`usage.usageState.${value}`, t("common.unknown"))}</SelectItem>)}
          </FilterSelect>
          <FilterSelect value={encoded(clientFamily)} onChange={(value) => setClientFamily(decoded(value))} placeholder={t("usage.allClients", "所有客户端")}>
            {[...clients].map(value => <SelectItem key={value} value={encoded(value)}>{clientLabel(value)}</SelectItem>)}
          </FilterSelect>
        </div>}
        {(chips.length > 0 || bundleId || userEmail || app !== "all") && (
          <div className="flex w-full flex-wrap items-center gap-2 text-xs">
            {!more && chips.map(({ label, value, remove }) => {
              const text = t("usage.filterValue", { label, value });
              return <button key={label} type="button" onClick={remove} aria-label={t("usage.removeFilter", { filter: text })}
                className="flex min-w-0 max-w-full items-center gap-1 rounded-md bg-muted px-2 py-1.5 text-left hover:underline">
                <span className="min-w-0 [overflow-wrap:anywhere]">{text}</span><X aria-hidden className="size-3.5 shrink-0" />
              </button>;
            })}
            <button type="button" className="py-1.5 text-primary hover:underline" onClick={clearFilters}>{t("usage.clearFilters")}</button>
          </div>
        )}
      </header>

      <UsageHero report={report} onUser={setUserEmail} onRecords={showRecords} range={range} filters={filters} />
      <UsageTrendChart range={range} filters={filters} rangeLabel={rangeLabel} />

      <Tabs ref={records} value={tab} onValueChange={value => {
        setTab(value);
        jumpKey.current = null;
        // The ranking keeps this query mounted even when its tab is closed.
        if (value === "shares") void shares.refetch({ cancelRefetch: false });
      }}>
        <TabsList className="max-w-full flex-wrap justify-start [&>button]:min-w-0 [&>button]:shrink-0">
          <TabsTrigger value="requests" className="gap-2"><ListFilter className="h-4 w-4" />{t("usage.requestLogs", "请求记录")}</TabsTrigger>
          <TabsTrigger value="providers" className="gap-2"><Activity className="h-4 w-4" />{t("usage.providerStats", "服务")}</TabsTrigger>
          <TabsTrigger value="models" className="gap-2"><BarChart3 className="h-4 w-4" />{t("usage.modelStats", "模型")}</TabsTrigger>
          <TabsTrigger value="shares" className="gap-2"><Share2 className="h-4 w-4" />{t("usage.shareUsers", "分享和用户")}</TabsTrigger>
          <TabsTrigger value="clients" className="gap-2"><Bot className="h-4 w-4" />{t("usage.clientStats", "客户端")}</TabsTrigger>
        </TabsList>
        <TabsContent value="requests" className="mt-4"><RequestLogTable key={requestTableKey} range={range} filters={filters} /></TabsContent>
        <TabsContent value="providers" className="mt-4"><ProviderStatsTable range={range} filters={filters} /></TabsContent>
        <TabsContent value="models" className="mt-4"><ModelStatsTable range={range} filters={filters} /></TabsContent>
        <TabsContent value="shares" className="mt-4"><ShareUsageTable report={report} onRecords={showRecords} /></TabsContent>
        <TabsContent value="clients" className="mt-4"><ClientStatsTable range={range} filters={filters} /></TabsContent>
      </Tabs>

    </div>
  );
}

function FilterSelect({ value, onChange, placeholder, singleLine, children }: { singleLine?: boolean; value: string; onChange: (value: string) => void; placeholder: string; children: React.ReactNode }) {
  return <Select value={value} onValueChange={onChange}>
    <SelectTrigger className={cn(
      "w-[calc(50%-0.25rem)] sm:w-[145px] max-w-full py-1 [&>span]:min-w-0 [&>span]:text-left [&>svg]:shrink-0",
      singleLine ? "[&>span]:truncate" : "min-h-9 h-auto [&>span]:whitespace-normal [&>span]:[overflow-wrap:anywhere]",
    )} title={placeholder}><SelectValue /></SelectTrigger>
    <SelectContent className="max-w-[min(320px,calc(100vw-2rem))] [overflow-wrap:anywhere]"><SelectItem value={ALL}>{placeholder}</SelectItem>{children}</SelectContent>
  </Select>;
}
