import React from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { QuotaIntervalContext, quotaFailureText, quotaFreshness, quotaTimeLabel } from "@/utils/providerQuotaUi";
import { ProviderQuotaMetaRow } from "@/components/providers/ProviderQuotaMetaRow";
import type {
  CodingPlanQuotaReason,
  CodingPlanQuotaSnapshot,
  CodingPlanQuotaState,
  CodingPlanQuotaWindow,
  ProviderResource,
} from "@/lib/api/providers";
import {
  useCodingPlanQuota,
  useRefreshCodingPlanQuota,
} from "@/lib/query/codingPlanQuota";
import { cn } from "@/lib/utils";

interface CodingPlanQuotaFooterProps {
  resource: ProviderResource;
  inline?: boolean;
  onEditUsageKey?: () => void;
}

const WINDOW_LABEL_KEYS: Record<CodingPlanQuotaWindow["kind"], string> = {
  five_hour: "provider.codingPlanQuota.fiveHour",
  daily: "provider.codingPlanQuota.daily",
  other: "provider.codingPlanQuota.other",
  weekly: "provider.codingPlanQuota.weekly",
  monthly: "provider.codingPlanQuota.monthly",
};

const STATE_LABEL_KEYS: Record<CodingPlanQuotaState, string> = {
  supported: "provider.codingPlanQuota.supported",
  stale: "provider.codingPlanQuota.stale",
  unknown: "provider.codingPlanQuota.unknown",
  unavailable: "provider.codingPlanQuota.unavailable",
};

const STATE_CLASSES: Record<CodingPlanQuotaState, string> = {
  supported: "text-green-600 dark:text-green-400",
  stale: "text-amber-600 dark:text-amber-400",
  unknown: "text-amber-600 dark:text-amber-400",
  unavailable: "text-muted-foreground",
};

const REASON_KEYS: Record<CodingPlanQuotaReason, string> = {
  no_quota_api: "provider.codingPlanQuota.reason.noQuotaApi",
  usage_key_missing: "provider.codingPlanQuota.reason.usageKeyMissing",
  plan_key_missing: "provider.codingPlanQuota.reason.planKeyMissing",
  key_rejected: "provider.codingPlanQuota.reason.keyRejected",
  permission_denied: "provider.codingPlanQuota.reason.permissionDenied",
  service_busy: "provider.codingPlanQuota.reason.serviceBusy",
  model_balances_only: "provider.codingPlanQuota.reason.modelBalancesOnly",
  unreadable: "provider.codingPlanQuota.reason.unreadable",
};
const USAGE_KEY_REASONS = new Set<CodingPlanQuotaReason | undefined>([
  "usage_key_missing",
  "key_rejected",
  "permission_denied",
]);

function compactNumber(value: number): string {
  return new Intl.NumberFormat("en-US", {
    maximumFractionDigits: value % 1 === 0 ? 0 : 2,
    useGrouping: false,
  }).format(value);
}

function resetCountdown(
  resetsAtMs: number | undefined,
  nowMs: number,
): string | null {
  if (!Number.isFinite(resetsAtMs) || resetsAtMs === undefined) return null;
  const remainingMinutes = Math.floor((resetsAtMs - nowMs) / 60_000);
  if (remainingMinutes <= 0) return null;
  if (remainingMinutes < 60) return `${remainingMinutes}m`;
  const hours = Math.floor(remainingMinutes / 60);
  if (hours < 24) return `${hours}h${remainingMinutes % 60}m`;
  return `${Math.floor(hours / 24)}d${hours % 24}h`;
}

export function formatCodingPlanQuotaWindow(
  window: CodingPlanQuotaWindow,
  t: TFunction,
  nowMs = Date.now(),
  observedAtMs?: number,
): string {
  const baseLabel = t(WINDOW_LABEL_KEYS[window.kind]);
  const scope = window.scope?.trim().replace(/_/g, " ");
  const label = scope ? `${baseLabel} (${scope})` : baseLabel;
  if (quotaFreshness(nowMs, observedAtMs, 0, false, window.kind, window.resetsAtMs) === "reset") {
    return label + " " + t("subscription.freshness.reset");
  }
  const amount =
    typeof window.used === "number" &&
    Number.isFinite(window.used) &&
    typeof window.limit === "number" &&
    Number.isFinite(window.limit)
      ? `${compactNumber(window.used)}/${compactNumber(window.limit)}${
          window.unit?.trim() ? ` ${window.unit.trim()}` : ""
        }`
      : null;
  const utilization = `${compactNumber(window.utilization)}%`;
  const countdown = resetCountdown(window.resetsAtMs, nowMs);
  return [
    label,
    amount,
    utilization,
    countdown
      ? t("provider.codingPlanQuota.resetsIn", { time: countdown })
      : null,
  ]
    .filter(Boolean)
    .join(" ");
}

export function formatCodingPlanQuotaSummary(
  snapshot: CodingPlanQuotaSnapshot,
  t: TFunction,
  nowMs = Date.now(),
): string {
  const { quota } = snapshot;
  if (quota.state === "unknown" || quota.state === "unavailable") {
    const reasonKey = quota.reasonCode && REASON_KEYS[quota.reasonCode];
    return reasonKey ? t(reasonKey) : t(STATE_LABEL_KEYS[quota.state]);
  }
  const windows = quota.windows.map((window) =>
    formatCodingPlanQuotaWindow(window, t, nowMs, quota.observedAtMs),
  );
  return [
    quota.plan?.trim(),
    ...windows,
    windows.length === 0 ? t("provider.codingPlanQuota.quotaAvailable") : null,
  ]
    .filter(Boolean)
    .join(" · ");
}

function refreshReason(t: TFunction, code?: CodingPlanQuotaReason) {
  if (code === "unreadable") return quotaFailureText(t, code);
  return code ? t(REASON_KEYS[code]) : quotaFailureText(t, "other");
}

export function CodingPlanQuotaFooter({
  resource,
  inline = false,
  onEditUsageKey,
}: CodingPlanQuotaFooterProps) {
  const { t } = useTranslation();
  const interval = React.useContext(QuotaIntervalContext);
  const hasContract = Boolean(resource.runtime?.codingPlan);
  const query = useCodingPlanQuota(resource, hasContract);
  const refresh = useRefreshCodingPlanQuota(resource);
  const [now, setNow] = React.useState(Date.now());
  const snapshot = query.data;

  React.useEffect(() => {
    if (
      !snapshot?.quota.observedAtMs &&
      !snapshot?.quota.windows.some((item) => item.resetsAtMs)
    ) {
      return;
    }
    const interval = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(interval);
  }, [snapshot]);

  if (!hasContract) return null;

  const loading = query.isFetching || refresh.isPending;
  const state = snapshot?.quota.state ?? "unknown";
  const stateLabel = query.isPending
    ? t("provider.codingPlanQuota.loading")
    : query.isError
      ? t("provider.codingPlanQuota.unknown")
      : t(STATE_LABEL_KEYS[state]);
  const observed = snapshot?.quota.observedAtMs;
  const reasonCode = snapshot?.quota.reasonCode;
  const failed = state === "stale" || refresh.isError || query.isError ||
    reasonCode === "service_busy" || reasonCode === "unreadable";
  const stale = quotaFreshness(now, observed, interval, failed) === "stale";
  const timeLabel = quotaTimeLabel(t, observed, now, stale,
    failed ? refreshReason(t, reasonCode) : undefined);
  const summary = snapshot
    ? formatCodingPlanQuotaSummary(snapshot, t, now)
    : query.isError
      ? t("provider.codingPlanQuota.queryFailed")
      : t("provider.codingPlanQuota.loading");
  const handleRefresh = () => {
    const report = (code?: CodingPlanQuotaReason) => toast.error(t("subscription.freshness.toast", {
      reason: refreshReason(t, code),
    }));
    void refresh.mutateAsync().then(({ quota }) => {
      if (quota.state !== "supported") report(quota.reasonCode);
    }, () => report());
  };

  const separateUsageKey = resource.runtime?.codingPlan?.quota.credentialSlots.some(
    ({ role }) => role !== "inference_credential",
  );
  const editUsageKey =
    separateUsageKey && onEditUsageKey && USAGE_KEY_REASONS.has(reasonCode) ? (
      <button type="button" className="underline underline-offset-2" onClick={onEditUsageKey}>
        {t(`provider.codingPlanQuota.${reasonCode === "usage_key_missing" ? "addUsageKey" : "changeUsageKey"}`)}
      </button>
    ) : null;

  // Nothing is wrong and refreshing cannot help, so say it once and quietly.
  if (reasonCode === "no_quota_api" || reasonCode === "usage_key_missing") {
    return (
      <p
        className="min-w-0 max-w-full text-right text-xs text-muted-foreground [overflow-wrap:anywhere]"
        data-coding-plan-quota-state={state}
      >
        {summary}
        {editUsageKey && <> · {editUsageKey}</>}
      </p>
    );
  }

  return (
    <div
      className={cn(
        "flex min-w-0 flex-col items-end gap-1",
        inline ? "max-w-full text-xs" : "w-full border-t border-border pt-3",
      )}
      data-coding-plan-quota-state={state}
    >
      <ProviderQuotaMetaRow
        timeLabel={timeLabel}
        failed={failed}
        loading={loading}
        onRefresh={(event) => {
          event.stopPropagation();
          handleRefresh();
        }}
        refreshTitle={t("provider.codingPlanQuota.refresh")}
        leading={!stale && (
          <span
            className={cn("text-[10px] font-semibold", STATE_CLASSES[state])}
          >
            {stateLabel}
          </span>
        )}
      />
      {(!failed || snapshot?.quota.windows.length) ? (
        <div className={cn("min-w-0 max-w-full text-right text-[10px] font-medium [overflow-wrap:anywhere]",
          stale ? "text-muted-foreground" : "text-foreground")}>
          {summary}
          {editUsageKey && <> · {editUsageKey}</>}
        </div>
      ) : editUsageKey}
    </div>
  );
}

export default CodingPlanQuotaFooter;
