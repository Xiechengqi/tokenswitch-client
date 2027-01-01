import { type MutableRefObject, useEffect, useMemo, useRef, useState } from "react";
import { Activity, BarChart3, Bot, LayoutGrid, ListFilter, RefreshCw, Share2 } from "lucide-react";
import { useIsFetching, useQueryClient } from "@tanstack/react-query";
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
import { usageKeys, useUsageFacets } from "@/lib/query/usage";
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
  const queryClient = useQueryClient();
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
  const [refreshIntervalMs, setRefreshIntervalMs] = useState(30_000);

  useUsageEventBridge();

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
    options: { refetchInterval: refreshIntervalMs || false },
  }).data?.data;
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

  const fetching = useIsFetching({ queryKey: usageKeys.all });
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

  return (
    <div className="min-w-0 max-w-full space-y-6 pb-8">
      <header className="flex w-full flex-wrap items-center gap-2">
        <div className="flex h-9 items-center rounded-md border bg-background p-1">
          {(["all", ...USAGE_APPS] as UsageAppFilter[]).map((value) => {
            const label = value === "all" ? t("common.all", "全部") : t(`usage.appFilter.${value}`, value);
            return <button key={value} type="button" title={label} aria-label={label} onClick={() => changeApp(value)} className={cn("flex h-7 min-w-8 items-center justify-center rounded px-2", app === value ? "bg-muted text-foreground" : "text-muted-foreground hover:text-foreground")}>
              {value === "all" ? <LayoutGrid className="h-4 w-4" /> : <ProviderIcon icon={APP_ICONS[value]} name={value} size={16} />}
            </button>;
          })}
        </div>

        <FilterSelect value={encoded(bundleId)} onChange={(value) => setBundleId(decoded(value))} placeholder={t("usage.allProviders", "所有服务")}>
          {(facets?.bundles ?? []).map((item) => <SelectItem key={item.bundleId} value={encoded(item.bundleId)}>{serviceLabel(item).text}</SelectItem>)}
        </FilterSelect>
        <FilterSelect value={encoded(shareId)} onChange={(value) => setShareId(decoded(value))} placeholder={t("usage.allShares", "所有分享")}>
          {(facets?.shares ?? []).map((item) => <SelectItem key={item.shareId} value={encoded(item.shareId)}>{shareLabel(item).text}</SelectItem>)}
        </FilterSelect>
        <FilterSelect value={encoded(userOption)} onChange={(value) => setUserEmail(decoded(value))} placeholder={t("usage.allUsers", "所有用户")}>
          {(facets?.users ?? []).map((item) => <SelectItem key={item.userEmail} value={encoded(item.userEmail)}>{item.userEmail}</SelectItem>)}
        </FilterSelect>
        <FilterSelect value={modelKey ? encoded(modelKey) : ALL} onChange={changeModel} placeholder={t("usage.allModels", "所有模型")}>
          {(facets?.models ?? []).filter((item) => app === "all" || item.app === app).map((item) => {
            const key = JSON.stringify([item.app, item.actualModel]);
            return <SelectItem key={key} value={encoded(key)}>{t(`usage.appFilter.${item.app}`)} · {usageModel(t, item.actualModel)}</SelectItem>;
          })}
        </FilterSelect>
        <FilterSelect value={encoded(failure ?? outcome)} onChange={changeResult} placeholder={t("usage.allOutcomes", "所有结果")}>
          {(["success", "pending"] as const).map(key => <SelectItem key={key} value={encoded(key)}>{t(`usage.outcomeValue.${key}`)}</SelectItem>)}
          <SelectItem value={encoded("failed")}>{t("usage.allFailed")}</SelectItem>
          <SelectItem value={encoded("service")}>{t("usage.failureClass.service")}</SelectItem>
          {SERVICE_FAILURE_REASONS.map(key => <SelectItem key={key} value={encoded(key)}>{t(`usage.serviceFailure.${key}`)}</SelectItem>)}
          <SelectItem value={encoded("blocked")}>{t("usage.failureClass.blocked")}</SelectItem>
          {BLOCK_REASONS.map(key => <SelectItem key={key} value={encoded(key)}>{t(`usage.blockReason.${key}`)}</SelectItem>)}
          {(["stopped", "rejected", "unknown"] as const).map(key => <SelectItem key={key} value={encoded(key)}>{t(`usage.failureClass.${key}`)}</SelectItem>)}
        </FilterSelect>
        <FilterSelect value={encoded(usageState)} onChange={(value) => {
          const next = decoded(value) as UsageFilters["usageState"];
          setUsageState(next);
          if (next === "missing_on_success") {
            setOutcome("success");
            setFailure(undefined);
          }
        }} placeholder={t("usage.allUsageStates", "所有用量状态")}>
          <SelectItem value={encoded("missing_on_success")}>{t("usage.usageState.missing_on_success")}</SelectItem>
          {(facets?.usageStates ?? []).map((item) => <SelectItem key={item.value} value={encoded(item.value)}>{t(`usage.usageState.${item.value}`, t("common.unknown"))}</SelectItem>)}
        </FilterSelect>
        <FilterSelect value={encoded(clientFamily)} onChange={(value) => setClientFamily(decoded(value))} placeholder={t("usage.allClients", "所有客户端")}>
          {(facets?.clients ?? []).map((item) => <SelectItem key={item.value} value={encoded(item.value)}>{agentClientLabel(item.value, null, { unrecorded: t("usage.clientUnrecorded", "未记录"), other: t("usage.clientOther", "其他客户端") })}</SelectItem>)}
        </FilterSelect>

        <Select value={String(refreshIntervalMs)} onValueChange={(value) => { setRefreshIntervalMs(Number(value)); void queryClient.invalidateQueries({ queryKey: usageKeys.all }); }}>
          <SelectTrigger className="h-9 w-fit max-w-full gap-2" title={t("usage.refreshInterval", "刷新间隔")}><span className="flex items-center gap-2"><RefreshCw className="h-3.5 w-3.5" /><SelectValue /></span></SelectTrigger>
          <SelectContent>{REFRESH_INTERVALS.map((value) => <SelectItem key={value} value={String(value)}>{value === 0 ? t("usage.refreshOff", "关闭") : t("usage.refreshSeconds", { seconds: value / 1_000 })}</SelectItem>)}</SelectContent>
        </Select>
        <UsageDateRangePicker selection={range} triggerLabel={rangeLabel} onApply={setRange} />
      </header>

      <UsageHero onRecords={showRecords} range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} />
      <UsageTrendChart range={range} filters={filters} rangeLabel={rangeLabel} refreshIntervalMs={refreshIntervalMs} />

      <Tabs ref={records} value={tab} onValueChange={value => { setTab(value); jumpKey.current = null; }}>
        <TabsList className="max-w-full flex-wrap justify-start [&>button]:min-w-0 [&>button]:shrink-0">
          <TabsTrigger value="requests" className="gap-2"><ListFilter className="h-4 w-4" />{t("usage.requestLogs", "请求记录")}</TabsTrigger>
          <TabsTrigger value="providers" className="gap-2"><Activity className="h-4 w-4" />{t("usage.providerStats", "服务")}</TabsTrigger>
          <TabsTrigger value="models" className="gap-2"><BarChart3 className="h-4 w-4" />{t("usage.modelStats", "模型")}</TabsTrigger>
          <TabsTrigger value="shares" className="gap-2"><Share2 className="h-4 w-4" />{t("usage.shareUsers", "分享和用户")}</TabsTrigger>
          <TabsTrigger value="clients" className="gap-2"><Bot className="h-4 w-4" />{t("usage.clientStats", "客户端")}</TabsTrigger>
        </TabsList>
        <TabsContent value="requests" className="mt-4"><RequestLogTable key={requestTableKey} range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} /></TabsContent>
        <TabsContent value="providers" className="mt-4"><ProviderStatsTable range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} /></TabsContent>
        <TabsContent value="models" className="mt-4"><ModelStatsTable range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} /></TabsContent>
        <TabsContent value="shares" className="mt-4"><ShareUsageTable onRecords={showRecords} range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} /></TabsContent>
        <TabsContent value="clients" className="mt-4"><ClientStatsTable range={range} filters={filters} refreshIntervalMs={refreshIntervalMs} /></TabsContent>
      </Tabs>

    </div>
  );
}

function FilterSelect({ value, onChange, placeholder, children }: { value: string; onChange: (value: string) => void; placeholder: string; children: React.ReactNode }) {
  return <Select value={value} onValueChange={onChange}>
    <SelectTrigger className="min-h-9 h-auto w-[145px] max-w-full py-1 [&>span]:whitespace-normal [&>span]:min-w-0 [&>span]:[overflow-wrap:anywhere] [&>span]:text-left [&>svg]:shrink-0" title={placeholder}><SelectValue /></SelectTrigger>
    <SelectContent className="max-w-[320px] [overflow-wrap:anywhere]"><SelectItem value={ALL}>{placeholder}</SelectItem>{children}</SelectContent>
  </Select>;
}
