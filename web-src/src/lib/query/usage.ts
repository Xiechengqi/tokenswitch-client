import { useForegroundPolling } from "./foreground";
import { useQuery } from "@tanstack/react-query";

import { usageApi, type UsageApiQuery } from "@/lib/api/usage";
import { resolveUsageRange } from "@/lib/usageRange";
import type {
  UsageFilters,
  UsageRangeSelection,
} from "@/types/usage";

const DEFAULT_REFETCH_INTERVAL_MS = 30_000;

export type UsageQueryOptions = {
  dashboard?: boolean;
  refetchInterval?: number | false;
  refetchIntervalInBackground?: boolean;
};

export type UsageQueryInput = {
  range: UsageRangeSelection;
  filters?: UsageFilters;
  options?: UsageQueryOptions;
};

export type UsageRequestsInput = UsageQueryInput & {
  cursor?: string;
  limit?: number;
  refetchOnMount?: "always";
};

function apiQuery(range: UsageRangeSelection, filters: UsageFilters = {}): UsageApiQuery {
  const { startDate, endDate } = resolveUsageRange(range);
  return {
    fromMs: (startDate + (range.preset === "1d" ? 1 : 0)) * 1_000,
    toMs: endDate * 1_000 + 1_000,
    ...filters,
  };
}

function rangeKey(range: UsageRangeSelection) {
  return [
    range.preset,
    range.customStartDate ?? null,
    range.customEndDate ?? null,
    range.liveEndTime ?? false,
  ] as const;
}

function filterKey(filters: UsageFilters = {}) {
  return [
    filters.app ?? null,
    filters.bundleId ?? null,
    filters.shareId ?? null,
    filters.userEmail ?? null,
    filters.actualModel ?? null,
    filters.outcome ?? null,
    filters.failure ?? null,
    filters.usageState ?? null,
    filters.clientFamily ?? null,
  ] as const;
}

function queryOptions(queryKey: readonly unknown[], options?: UsageQueryOptions) {
  if (options?.dashboard) {
    return {
      queryKey: [...usageKeys.dashboard, ...queryKey],
      enabled: () => document.visibilityState !== "hidden",
      retry: false,
      staleTime: 0,
      refetchInterval: false as const,
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
    };
  }
  return {
    queryKey,
    refetchInterval: options?.refetchInterval ?? DEFAULT_REFETCH_INTERVAL_MS,
    refetchIntervalInBackground: options?.refetchIntervalInBackground ?? false,
  };
}

export const usageKeys = {
  all: ["usage"] as const,
  home: ["home-usage"] as const,
  dashboard: ["usage-dashboard"] as const,
  resource: (
    resource: string,
    range: UsageRangeSelection,
    filters?: UsageFilters,
    suffix: readonly unknown[] = [],
  ) =>
    [
      ...usageKeys.all,
      resource,
      ...rangeKey(range),
      ...filterKey(filters),
      ...suffix,
    ] as const,
  detail: (requestId: string) => [...usageKeys.all, "request", requestId] as const,
};

export function useUsageOverview({ range, filters, options, home, enabled }: UsageQueryInput & { home?: boolean; enabled?: boolean }) {
  return useQuery({
    enabled,
    ...queryOptions(home ? [...usageKeys.home, "owner", "overview"] : usageKeys.resource("overview", range, filters), options),
    ...(home && { retry: false, staleTime: 60_000, refetchOnWindowFocus: true }),
    queryFn: () => usageApi.overview(apiQuery(range, filters)),
  });
}

export function useUsageTrends({ range, filters, options }: UsageQueryInput) {
  const { startDate, endDate } = resolveUsageRange(range);
  const windowMs = endDate - startDate <= 24 * 60 * 60 ? 60 * 60 * 1_000 : 24 * 60 * 60 * 1_000;
  return useQuery({
    ...queryOptions(usageKeys.resource("trends", range, filters, [windowMs]), options),
    queryFn: () => usageApi.trends(apiQuery(range, filters), windowMs),
  });
}

export function useUsageFacets({ range, filters, options }: UsageQueryInput) {
  return useQuery({
    ...queryOptions(usageKeys.resource("facets", range, filters), options),
    queryFn: () => usageApi.facets(apiQuery(range, filters)),
  });
}

export function useProviderBundles({ range, filters, options, homeScope }: UsageQueryInput & { homeScope?: string }) {
  return useQuery({
    ...queryOptions(homeScope ? [...usageKeys.home, homeScope] : usageKeys.resource("provider-bundles", range, filters), options),
    ...(homeScope && { retry: false, staleTime: 60_000, refetchOnWindowFocus: true }),
    queryFn: () => usageApi.providerBundles(apiQuery(range, filters)),
  });
}

export function useModelUsage({ range, filters, options }: UsageQueryInput) {
  return useQuery({
    ...queryOptions(usageKeys.resource("models", range, filters), options),
    queryFn: () => usageApi.models(apiQuery(range, filters)),
  });
}

export function useShareUsage({ range, filters, options }: UsageQueryInput) {
  return useQuery({
    ...queryOptions(usageKeys.resource("shares", range, filters), options),
    queryFn: () => usageApi.shares(apiQuery(range, filters)),
  });
}

export function useClientUsage({ range, filters, options }: UsageQueryInput) {
  return useQuery({
    ...queryOptions(usageKeys.resource("clients", range, filters), options),
    queryFn: () => usageApi.clients(apiQuery(range, filters)),
  });
}

export function useRecentShareRequests(enabled: boolean) {
  return useQuery({
    queryKey: [...usageKeys.all, "recent-shares"],
    queryFn: () => usageApi.recentShares(apiQuery({ preset: "7d" })),
    ...useForegroundPolling(10000, enabled),
  });
}

export function useUsageRequests({
  range,
  filters,
  cursor,
  limit = 50,
  refetchOnMount,
  options,
}: UsageRequestsInput) {
  const polling = useForegroundPolling(options?.refetchInterval ?? DEFAULT_REFETCH_INTERVAL_MS);
  const queryKey = usageKeys.resource("requests", range, filters, [cursor ?? null, limit]);
  return useQuery({
    ...(options?.dashboard ? queryOptions(queryKey, options) : { queryKey, ...polling, refetchOnMount }),
    queryFn: () => usageApi.requests(apiQuery(range, filters), cursor, limit),
  });
}

export function useUsageRequest(requestId: string) {
  return useQuery({
    queryKey: usageKeys.detail(requestId),
    queryFn: () => usageApi.request(requestId),
    enabled: requestId.length > 0,
  });
}
