import React from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { QuotaIntervalContext, quotaFailureText, quotaFreshness, quotaTimeLabel } from "@/utils/providerQuotaUi";
import { ProviderQuotaMetaRow } from "@/components/providers/ProviderQuotaMetaRow";
import type {
  OllamaCloudModelUsage,
  OllamaCloudSnapshot,
  OllamaCloudSnapshotStatus,
  OllamaCloudUsageWindow,
  ProviderResource,
} from "@/lib/api/providers";
import { ollamaCloudKeys, useOllamaQuota, useRefreshOllamaQuota } from "@/lib/query/ollama";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { providersApi, type OllamaDeviceStatus } from "@/lib/api/providers";
import { cn } from "@/lib/utils";
import { extractErrorMessage } from "@/utils/errorUtils";

interface OllamaQuotaFooterProps {
  resource: ProviderResource;
  inline?: boolean;
}

const STATUS_CLASSES: Record<OllamaCloudSnapshotStatus, string> = {
  complete: "text-green-700 dark:text-green-400",
  partial: "text-amber-700 dark:text-amber-400",
  stale: "text-amber-700 dark:text-amber-400",
  error: "text-destructive",
  unconfigured: "text-muted-foreground",
};

function compactNumber(value: number): string {
  return new Intl.NumberFormat("en-US", {
    maximumFractionDigits: value % 1 === 0 ? 0 : 1,
    useGrouping: false,
  }).format(value);
}

function activityCost(value: string): string {
  const parsed = Number(value);
  if (!Number.isFinite(parsed)) return value;
  const rounded = parsed.toFixed(1);
  return parsed !== 0 && Number(rounded) === 0 ? value : rounded;
}

function usageWindowLabel(
  window: OllamaCloudUsageWindow,
  t: TFunction,
): string {
  return `${t(`provider.ollama.${window.kind}`)} ${compactNumber(
    window.utilization,
  )}%`;
}

function accountLabel(snapshot: OllamaCloudSnapshot): string | null {
  const account = snapshot.account.data;
  if (!account) return null;
  const identity =
    account.email?.trim() || account.name?.trim() || account.id?.trim();
  const parts = [account.plan?.trim(), identity].filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : null;
}

function ollamaFailure(snapshot: OllamaCloudSnapshot, t: TFunction) {
  const kind = snapshot.balance?.errorKind ?? snapshot.usage.errorKind ?? snapshot.account.errorKind;
  if (kind === "authentication") return quotaFailureText(t, "login");
  if (kind === "rate_limited") return quotaFailureText(t, kind);
  if (kind === "invalid_response") return quotaFailureText(t, "unreadable");
  if (kind === "transient" || snapshot.status === "error" || snapshot.status === "stale") {
    return quotaFailureText(t, "other");
  }
}

export function formatOllamaCloudSummary(
  snapshot: OllamaCloudSnapshot,
  t: TFunction,
  now = Date.now(),
): string {
  const identity = accountLabel(snapshot);
  const history = snapshot.usage.data?.history;
  const balance = snapshot.balance?.data;
  const money = (value: number) =>
    new Intl.NumberFormat(undefined, {
      style: "currency",
      currency: "USD",
      minimumFractionDigits: 2,
      maximumFractionDigits: 8,
    }).format(value);
  const resetTime = (stamp: string) =>
    t("provider.ollama.resets", { value: new Date(stamp).toLocaleString() });
  const included = balance?.included;
  const windows =
    included?.kind === "windows"
      ? (["session", "weekly"] as const).map((kind) => {
          const window = included[kind];
          if (!window) return undefined;
          if (quotaFreshness(now, snapshot.balance?.observedAtMs, 0, false, kind, window.resetsAt) === "reset") {
            return t(`provider.ollama.${kind}`) + " " + t("subscription.freshness.reset");
          }
          return t("provider.ollama.window", {
            name: t(`provider.ollama.${kind}`),
            value: compactNumber(window.remainingPercent),
            reset: resetTime(window.resetsAt),
          });
        })
      : !balance
        ? (snapshot.usage.data?.limits.map((window) =>
            quotaFreshness(now, snapshot.usage.observedAtMs, 0, false, window.kind) === "reset"
              ? t(`provider.ollama.${window.kind}`) + " " + t("subscription.freshness.reset")
              : usageWindowLabel(window, t),
          ) ?? [])
        : [];
  const cost = snapshot.usage.data?.activity?.cost;
  const usage = [
    ...windows,
    included?.kind === "credits"
      ? Date.parse(included.until) <= now ? t("subscription.freshness.reset") : t("provider.ollama.included", {
          balance: money(included.balanceUsd),
          allowance: money(included.allowanceUsd),
          reset: resetTime(included.until),
        })
      : undefined,
    balance
      ? t("provider.ollama.purchased", { value: money(balance.purchasedUsd) })
      : undefined,
    history
      ? t("provider.ollama.requests", {
          range: history.range,
          count: history.totals.request_count,
        })
      : undefined,
    history?.totals.usage_usd !== undefined
      ? t("provider.ollama.historyCost", {
          value: money(history.totals.usage_usd),
        })
      : cost !== undefined
        ? t("provider.ollama.cost", { value: activityCost(cost) })
        : undefined,
  ].filter(Boolean);
  return [identity, ...usage].filter(Boolean).join(" · ") || t(`provider.ollama.${snapshot.status}`);
}

function formatModelList(
  models: OllamaCloudModelUsage[],
  modelsTruncated: boolean,
  t: TFunction,
  visibleLimit = 3,
): string {
  const visible = models
    .slice(0, visibleLimit)
    .map((model) => `${model.name} ${model.requestCount}`);
  const hidden = Math.max(0, models.length - visible.length);
  if (hidden > 0 || modelsTruncated) {
    visible.push(
      t("provider.ollama.modelsMore", {
        count: hidden + (modelsTruncated ? 1 : 0),
      }),
    );
  }
  return visible.join(", ");
}

export function formatOllamaCloudModels(
  snapshot: OllamaCloudSnapshot,
  t: TFunction,
  now = Date.now(),
): string {
  const groups = snapshot.usage.data?.history?.totals.groups;
  if (groups)
    return formatModelList(
      groups.map((row) => ({
        name: row.model,
        requestCount: row.request_count,
      })),
      false,
      t,
    );
  return (
    snapshot.usage.data?.limits
      .filter((window) => quotaFreshness(now, snapshot.usage.observedAtMs, 0, false, window.kind) !== "reset")
      .map((window) => {
        const models = formatModelList(
          window.models,
          window.modelsTruncated,
          t,
        );
        return models
          ? `${t(`provider.ollama.${window.kind}`)}: ${models}`
          : null;
      })
      .filter(Boolean)
      .join(" · ") ?? ""
  );
}

function observedAt(snapshot?: OllamaCloudSnapshot): number | undefined {
  if (!snapshot) return undefined;
  return snapshot.balance?.observedAtMs ?? snapshot.usage.observedAtMs ?? snapshot.account.observedAtMs;
}

function OllamaDeviceControls({ resource }: { resource: ProviderResource }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const queryKey = [
    "ollama-device",
    resource.app,
    resource.provider.id,
    resource.revision,
  ];
  const binding = useQuery({
    queryKey,
    queryFn: () => providersApi.manageOllamaDevice(resource, "status"),
    gcTime: 0,
    retry: false,
  });
  const action = useMutation({
    mutationFn: (op: "start" | "confirm" | "revoke") =>
      providersApi.manageOllamaDevice(resource, op, binding.data),
    onSuccess: async (next: OllamaDeviceStatus) => {
      client.setQueryData(queryKey, next);
      await Promise.all([
        client.invalidateQueries({ queryKey: ["provider-bundles"] }),
        client.invalidateQueries({ queryKey: ollamaCloudKeys.all }),
      ]);
    },
    onError: (error) => {
      toast.error(extractErrorMessage(error));
      void binding.refetch();
    },
  });
  if (!binding.data)
    return binding.isError ? (
      <button type="button" onClick={() => void binding.refetch()}>
        {t("provider.ollama.refresh")}
      </button>
    ) : null;
  const { status, connectUrl } = binding.data;
  return (
    <div
      className="flex items-center gap-2 text-xs"
      onClick={(event) => event.stopPropagation()}
    >
      {status === "pending" && connectUrl && (
        <a
          href={connectUrl}
          target="_blank"
          rel="noreferrer"
          className="underline"
        >
          {t("provider.ollama.openSignIn")}
        </a>
      )}
      {status !== "connected" && (
        <button
          type="button"
          disabled={action.isPending}
          onClick={() =>
            action.mutate(status === "pending" ? "confirm" : "start")
          }
        >
          {t(
            status === "pending"
              ? "provider.ollama.checkSignIn"
              : "provider.ollama.startSignIn",
          )}
        </button>
      )}
      {status !== "unconfigured" && (
        <button
          type="button"
          disabled={action.isPending}
          onClick={() => action.mutate("revoke")}
        >
          {t("provider.ollama.revoke")}
        </button>
      )}
    </div>
  );
}

const OllamaQuotaFooter: React.FC<OllamaQuotaFooterProps> = ({
  resource,
  inline = false,
}) => {
  const { t } = useTranslation();
  const interval = React.useContext(QuotaIntervalContext);
  const query = useOllamaQuota(resource);
  const refresh = useRefreshOllamaQuota(resource);
  const [now, setNow] = React.useState(Date.now());
  const snapshot = query.data;
  const timestamp = observedAt(snapshot);

  React.useEffect(() => {
    if (!timestamp && !snapshot?.balance?.data?.included) return;
    const interval = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(interval);
  }, [timestamp, snapshot]);

  const status = query.isError ? "error" : (snapshot?.status ?? "unconfigured");
  const loading = query.isFetching || refresh.isPending;
  const statusLabel = query.isPending
    ? t("provider.ollama.loading")
    : query.isError
      ? t("provider.ollama.error")
      : t(`provider.ollama.${status}`);
  const showStatusLabel =
    query.isPending || query.isError || status !== "complete";
  const summary = snapshot
    ? formatOllamaCloudSummary(snapshot, t, now)
    : query.isError
      ? t("provider.ollama.queryFailed")
      : t("provider.ollama.loading");
  const models = snapshot ? formatOllamaCloudModels(snapshot, t, now) : "";
  const failure = query.isError || refresh.isError ? quotaFailureText(t, "other") : snapshot && ollamaFailure(snapshot, t);
  const stale = quotaFreshness(now, timestamp, interval, !!failure) === "stale";
  const timeLabel = quotaTimeLabel(t, timestamp, now, stale, failure);
  const handleRefresh = () => {
    const report = (reason: string) => toast.error(t("subscription.freshness.toast", { reason }));
    void refresh.mutateAsync().then((next) => {
      const reason = ollamaFailure(next, t);
      if (reason) report(reason);
    }, () => report(quotaFailureText(t, "other")));
  };

  return (
    <div
      className={cn(
        "flex min-w-0 flex-col items-end gap-1",
        inline ? "max-w-full text-xs" : "w-full border-t border-border pt-3",
      )}
      data-ollama-cloud-status={query.isPending ? "loading" : status}
    >
      {resource.profileId?.endsWith(".ollama_device") && (
        <OllamaDeviceControls resource={resource} />
      )}
      <ProviderQuotaMetaRow
        timeLabel={timeLabel}
        failed={!!failure}
        loading={loading}
        onRefresh={(event) => {
          event.stopPropagation();
          handleRefresh();
        }}
        refreshTitle={t("provider.ollama.refresh")}
        leading={
          showStatusLabel && !failure ? (
            <span
              className={cn(
                "text-[10px] font-semibold",
                STATUS_CLASSES[status],
              )}
            >
              {statusLabel}
            </span>
          ) : undefined
        }
      />
      <div className={cn("min-w-0 max-w-full text-right text-[10px] font-medium [overflow-wrap:anywhere]", stale ? "text-muted-foreground" : "text-foreground")}>
        {summary}
      </div>
      {models && (
        <div
          className="min-w-0 max-w-full text-right text-[10px] text-muted-foreground break-words"
          title={models}
        >
          {models}
        </div>
      )}
    </div>
  );
};

export default OllamaQuotaFooter;
