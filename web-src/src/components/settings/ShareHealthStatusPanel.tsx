import { connectionError, publicConnectionStopped, waitingForConnection } from "@/utils/publicConnection";
import { useMemo } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  ChevronRight,
  Loader2,
  XCircle,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type {
  ShareHealthItem,
  ShareHealthLevel,
  ShareHealthStatus,
} from "@/lib/api/share";
import { shareRecoveryError } from "@/lib/api/share";
import type { useShareHealthQuery } from "@/lib/query";

function healthLabel(level: ShareHealthLevel, t: TFunction): string {
  switch (level) {
    case "healthy":
      return t("settings.share.health.status.healthy", { defaultValue: "正常" });
    case "warning":
      return t("settings.share.health.status.warning", {
        defaultValue: "需关注",
      });
    case "unhealthy":
      return t("settings.share.health.status.unhealthy", {
        defaultValue: "异常",
      });
  }
}

function healthTone(level: ShareHealthLevel) {
  switch (level) {
    case "healthy":
      return {
        icon: CheckCircle2,
        border: "border-emerald-500/40",
        bg: "bg-emerald-500/5",
        text: "text-emerald-700 dark:text-emerald-400",
        dot: "bg-success",
      };
    case "warning":
      return {
        icon: AlertTriangle,
        border: "border-amber-500/40",
        bg: "bg-amber-500/5",
        text: "text-amber-800 dark:text-amber-400",
        dot: "bg-warning",
      };
    case "unhealthy":
      return {
        icon: XCircle,
        border: "border-red-500/40",
        bg: "bg-red-500/5",
        text: "text-red-700 dark:text-red-400",
        dot: "bg-danger",
      };
  }
}

function formatRelativeTime(
  value?: number | null,
  t?: TFunction,
): string | null {
  if (value == null || value <= 0) return null;
  const deltaMs = Date.now() - value;
  if (deltaMs < 60_000) {
    return t?.("settings.share.health.justNow", { defaultValue: "刚刚" }) ?? "刚刚";
  }
  if (deltaMs < 3_600_000) {
    const minutes = Math.max(1, Math.round(deltaMs / 60_000));
    return (
      t?.("settings.share.health.minutesAgo", {
        defaultValue: "{{count}} 分钟前",
        count: minutes,
      }) ?? `${minutes} 分钟前`
    );
  }
  return new Date(value).toLocaleString();
}

export function formatShareHealthOverview(
  health: ShareHealthStatus | undefined,
  t: TFunction,
): string {
  if (!health) return t("settings.share.sections.health.descriptionLoading");
  return health.overall === "healthy"
    ? t("settings.share.health.overall.healthy")
    : t("settings.share.health.overall.warning", { count: health.issueCount });
}

function paused(share: ShareHealthItem) {
  return !share.enabled && share.shareStatus === "paused" && share.status === "healthy";
}

function stateLabel(value: string, t: TFunction) {
  const label = ["active", "paused", "expired", "exhausted", "running", "reconnecting", "stopped", "offline"].includes(value)
    ? t(`share.statuses.${value}`)
    : t(`settings.share.health.states.${value}`, { defaultValue: "" });
  return label || <span title={value}>{t("share.statuses.unknown")}</span>;
}

function ShareConnection({ share, t, publicStopped }: { share: ShareHealthItem; t: TFunction; publicStopped: boolean }) {
  const stopped = paused(share);
  const tunnel = share.tunnelStatus;
  const active = share.enabled && share.shareStatus === "active";
  const waiting = publicStopped && active;
  const label = waiting ? t("settings.share.clientTunnel.waitingStart")
    : stopped ? t("share.statuses.paused")
    : share.status === "healthy" ? t("settings.share.health.connected")
    : healthLabel(share.status, t);
  return (
    <div className="rounded-md border border-border/50 bg-background/60 px-3 py-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="truncate text-sm font-medium">{share.name}</span>
        <span className={cn("max-w-full text-xs font-medium [overflow-wrap:anywhere]", stopped || waiting ? "text-muted-foreground" : healthTone(share.status).text)}>
          {label}
        </span>
      </div>
      {!waiting && share.status !== "healthy" && (
        <div className="flex flex-wrap gap-2 text-xs text-muted-foreground">
          {share.shareStatus !== "active" && <span>{stateLabel(share.shareStatus, t)}</span>}
          {active && !tunnel && <span>{t("settings.share.health.notConnected")}</span>}
          {tunnel && !["connected", "running", "active"].includes(tunnel) && <span>{stateLabel(tunnel, t)}</span>}
        </div>
      )}
      {!waiting && [...new Set([share.routerLastSyncError, share.tunnelError])].map(error => error &&
        !(tunnel === "waiting_client" && waitingForConnection(error)) && (
        <p key={error} className="mt-1 text-xs text-red-700 dark:text-red-400 [overflow-wrap:anywhere]">{shareRecoveryError(error) ? t("shareRecovery.unsynced") : connectionError(error, t)}</p>
      ))}
    </div>
  );
}

function HealthBadge({
  level,
  t,
}: {
  level: ShareHealthLevel;
  t: TFunction;
}) {
  const tone = healthTone(level);
  const Icon = tone.icon;
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-xs font-medium",
        tone.bg,
        tone.text,
      )}
    >
      <Icon className="h-3.5 w-3.5" />
      {healthLabel(level, t)}
    </span>
  );
}

function HealthLinkCard({
  title,
  level,
  detail,
  meta,
  error,
  t,
}: {
  title: string;
  level: ShareHealthLevel;
  detail?: string | null;
  meta?: string | null;
  error?: string | null;
  t: TFunction;
}) {
  const tone = healthTone(level);
  return (
    <div
      className={cn(
        "rounded-lg border px-4 py-3",
        tone.border,
        tone.bg,
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 space-y-1">
          <div className="flex items-center gap-2">
            <span className={cn("h-2 w-2 shrink-0 rounded-full", tone.dot)} />
            <span className="text-sm font-medium">{title}</span>
          </div>
          {detail ? (
            <p className="truncate pl-4 text-sm text-muted-foreground">
              {detail}
            </p>
          ) : null}
          {meta ? (
            <p className="pl-4 text-xs text-muted-foreground">{meta}</p>
          ) : null}
          {error ? (
            <p className="pl-4 text-xs text-red-700 dark:text-red-400">
              {connectionError(error, t)}
            </p>
          ) : null}
        </div>
        <HealthBadge level={level} t={t} />
      </div>
    </div>
  );
}

export function ShareHealthStatusPanel({ query }: { query: ReturnType<typeof useShareHealthQuery> }) {
  const { t } = useTranslation();
  const { data, isLoading, isError, refetch, isFetching } = query;

  const overallTone = useMemo(
    () => healthTone(data?.overall ?? "warning"),
    [data?.overall],
  );
  const OverallIcon = overallTone.icon;

  if (isLoading && !data) {
    return (
      <div className="flex items-center justify-center py-8 text-sm text-muted-foreground">
        <Loader2 className="mr-2 h-4 w-4 animate-spin" />
        {t("settings.share.health.loading", { defaultValue: "正在检查连接…" })}
      </div>
    );
  }

  if (isError || !data) {
    return (
      <div className="space-y-3 rounded-lg border border-border/60 bg-muted/20 px-4 py-4">
        <p className="text-sm text-muted-foreground">
          {t("settings.share.health.loadFailed", {
            defaultValue: "无法加载连接状态，请稍后重试。",
          })}
        </p>
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => void refetch()}
        >
          {t("common.refresh", { defaultValue: "刷新" })}
        </Button>
      </div>
    );
  }

  const routerMeta = data.router.registered
    ? [
        t("settings.share.health.router.registered", {
          defaultValue: "已注册",
        }),
        formatRelativeTime(data.router.lastHeartbeatMs, t),
      ]
        .filter(Boolean)
        .join(" · ")
    : t("settings.share.health.router.notRegistered", {
        defaultValue: "未注册",
      });

  const publicStopped = publicConnectionStopped(data.clientTunnel.connectivityStatus);
  const clientMeta = (() => {
    if (publicStopped) return t("settings.share.clientTunnel.stopped");
    const claimStatus = data.clientTunnel.claimStatus;
    const connectivity = data.clientTunnel.connectivityStatus;
    if (claimStatus === "conflict") {
      return t("settings.share.health.clientTunnel.conflict", {
        defaultValue: "子域名冲突，未在 Router 注册",
      });
    }
    if (claimStatus === "error") {
      return t("settings.share.health.clientTunnel.claimFailed", {
        defaultValue: "Router 注册失败",
      });
    }
    if (claimStatus === "unclaimed") {
      return t("settings.share.health.clientTunnel.unclaimed", {
        defaultValue: "已配置，未在 Router 注册",
      });
    }
    if (connectivity === "connected") {
      return t("settings.share.health.clientTunnel.running", {
        defaultValue: "已连接",
      });
    }
    if (connectivity === "connecting") {
      return t("settings.share.health.clientTunnel.connecting", {
        defaultValue: "正在连接",
      });
    }
    if (data.clientTunnel.expectedUrl || data.clientTunnel.subdomain) {
      return t("settings.share.health.clientTunnel.stopped", {
        defaultValue: "已注册但未连接",
      });
    }
    return t("settings.share.health.notConfigured", {
      defaultValue: "未配置",
    });
  })();

  const pausedCount = data.shares.filter(paused).length;
  const healthy = publicStopped ? 0 : data.shares.filter(share => share.status === "healthy").length - pausedCount;
  const shareLevel = publicStopped ? "warning" : data.shares.some(share => share.status === "unhealthy")
    ? "unhealthy" : data.shareIssueCount ? "warning" : "healthy";
  const shareTone = healthTone(shareLevel);

  return (
    <div className="min-w-0 space-y-4 [overflow-wrap:anywhere]">
      <div
        className={cn(
          "flex flex-wrap items-center justify-between gap-3 rounded-xl border px-4 py-3",
          overallTone.border,
          overallTone.bg,
        )}
      >
        <div className="flex items-center gap-3">
          <div
            className={cn(
              "flex h-10 w-10 items-center justify-center rounded-full",
              overallTone.bg,
            )}
          >
            <OverallIcon className={cn("h-5 w-5", overallTone.text)} />
          </div>
          <div>
            <p className="text-sm font-medium">
              {t("settings.share.health.overallTitle", {
                defaultValue: "连接总览",
              })}
            </p>
            <p className={cn("text-sm", overallTone.text)}>
              {formatShareHealthOverview(data, t)}
            </p>
          </div>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          disabled={isFetching}
          onClick={() => void refetch()}
        >
          {isFetching ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : (
            t("common.refresh", { defaultValue: "刷新" })
          )}
        </Button>
      </div>

      <div className="space-y-2">
        <div className="flex items-center gap-2 text-xs font-medium uppercase tracking-wide text-muted-foreground">
          <Activity className="h-3.5 w-3.5" />
          {t("settings.share.health.chainTitle", {
            defaultValue: "连接详情",
          })}
        </div>

        <HealthLinkCard
          title={t("settings.share.health.router.title", {
            defaultValue: "Router",
          })}
          level={data.router.status}
          detail={data.router.domain || undefined}
          meta={routerMeta}
          error={shareRecoveryError(data.router.lastError) ? t("shareRecovery.unsynced") : data.router.lastError}
          t={t}
        />

        <div className="flex justify-center">
          <ChevronRight className="h-4 w-4 rotate-90 text-muted-foreground" />
        </div>

        <HealthLinkCard
          title={t("settings.share.health.clientTunnel.title", {
            defaultValue: "对外连接",
          })}
          level={data.clientTunnel.status}
          detail={
            data.clientTunnel.activeUrl ||
            data.clientTunnel.expectedUrl ||
            (data.clientTunnel.subdomain
              ? `${data.clientTunnel.subdomain}.${data.router.domain}`
              : undefined)
          }
          meta={clientMeta}
          error={publicStopped ? null : data.clientTunnel.lastError}
          t={t}
        />

        <div className="flex justify-center">
          <ChevronRight className="h-4 w-4 rotate-90 text-muted-foreground" />
        </div>

        <div className={cn("rounded-lg border px-4 py-3", shareTone.border, shareTone.bg)}>
          <div className="mb-3 flex items-center justify-between gap-3">
            <div className="flex items-center gap-2">
              <span className={cn("h-2 w-2 rounded-full", shareTone.dot)} />
              <span className="text-sm font-medium">{t("settings.share.health.shares.title")}</span>
            </div>
            {publicStopped ? <span className="text-xs text-muted-foreground">{t("settings.share.health.notConnected")}</span>
              : <HealthBadge level={shareLevel} t={t} />}
          </div>

          {data.shares.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              {t("settings.share.health.noShares", {
                defaultValue: "暂无分享",
              })}
            </p>
          ) : (
            <div className="space-y-2">
              <p className="text-xs text-muted-foreground">
                {t("settings.share.health.shares.summary", { healthy })}
                {pausedCount > 0 && ` · ${t("settings.share.health.shares.paused", { paused: pausedCount })}`}
              </p>
              {data.shares.map(share => <ShareConnection key={share.id} share={share} t={t} publicStopped={publicStopped} />)}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
