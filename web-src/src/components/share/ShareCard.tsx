import type { RecentShareRequest } from "@/types/usage";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ChevronDown,
  ChevronRight,
  Copy,
  Play,
  Power,
  RotateCcw,
  Trash2,
} from "lucide-react";
import type {
  ShareRecord,
  TunnelConfig,
  TunnelInfo,
} from "@/lib/api";
import {
  shareSupportedApps,
} from "@/lib/api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent } from "@/components/ui/card";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { cn } from "@/lib/utils";
import { formatRelativeTime } from "@/components/SubscriptionQuotaFooter";
import { BundleHealth } from "@/server/providers/bundles/ProviderBundleCard";
import type { ShareService } from "@/server/providers/bundles/ProviderBundlesPage";
import { ShareAccess } from "./ShareAccess";
import { copyText } from "@/lib/clipboard";
import { toast } from "sonner";
import { formatShareRouterDisplay } from "@/utils/shareRouter";
import { ShareDisplayStatusBadge } from "./ShareDisplayStatusBadge";
import { getLocaleFromLanguage } from "@/components/usage/format";
import { ShareRequestLogTable } from "./ShareRequestLogTable";
import {
  formatShareTokenUsage,
  shareLimitStatus,
  formatUtcDateTime,
  getProviderCardShareDisplayStatus,
  getShareTunnelRuntimeStatus,
  getShareUsageRatio,
  isPermanentExpiry,
  isShareActionAllowed,
  isUnlimitedParallelLimit,
  isUnlimitedTokenLimit,
  resolveShareTunnelInfo,
} from "@/utils/shareUtils";

interface ShareCardProps {
  share: ShareRecord;
  recent?: RecentShareRequest[];
  service?: ShareService;
  onShowPeople?: () => void;
  onCloseOverview?: () => void;
  disconnected?: boolean;
  syncFailed?: boolean;
  tunnelStatus?: TunnelInfo | null;
  tunnelConfig: TunnelConfig;
  tunnelConfigured: boolean;
  pendingAction?: string | null;
  shareScoped?: boolean;
  readOnly?: boolean;
  hideRuntimeActions?: boolean;
  onDelete: (share: ShareRecord) => void;
  onEnable: (share: ShareRecord) => void;
  onDisable: (share: ShareRecord) => void;
  onResetUsage: (share: ShareRecord) => Promise<void> | void;
}

export function ShareCard({
  share,
  recent,
  service,
  onShowPeople,
  onCloseOverview,
  disconnected,
  syncFailed,
  tunnelStatus,
  tunnelConfig,
  tunnelConfigured,
  pendingAction,
  shareScoped,
  readOnly = false,
  hideRuntimeActions = false,
  onDelete,
  onEnable,
  onDisable,
  onResetUsage,
}: ShareCardProps) {
  const { t, i18n } = useTranslation();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [resetConfirmOpen, setResetConfirmOpen] = useState(false);
  const latest = recent?.[0]?.startedAtMs;
  const ratio = getShareUsageRatio(share);
  const usage = formatShareTokenUsage(share, i18n.language);
  const name = service?.bundle.name || share.name;
  const apps = shareSupportedApps(share).filter(app =>
    (!service || service.bundle.enabledApps.includes(app)) &&
    (!share.enabledApps || share.enabledApps.includes(app)),
  );
  const isBusy = pendingAction === share.id;
  const tunnelDisplay = resolveShareTunnelInfo(share, tunnelConfig);
  const tunnelRuntimeStatus = getShareTunnelRuntimeStatus(share, tunnelStatus);
  const displayStatus = shareLimitStatus(share).stopped ?? (disconnected || syncFailed ? "connection_error"
    : share.status === "active" && share.routerSync?.status === "pending" ? "connecting"
    : getProviderCardShareDisplayStatus(share));

  const canDisable = isShareActionAllowed(
    share,
    "disable",
    tunnelConfigured,
    tunnelStatus,
  );
  const canEnable = isShareActionAllowed(
    share,
    "enable",
    tunnelConfigured,
    tunnelStatus,
  );
  const standalone = share.personalOnly === undefined;
  const canDelete = share.status === "paused";

  const handleCopy = async (value: string, key: string) => {
    await copyText(value);
    toast.success(t(key));
  };

  return (
    <Card className="min-w-0 border-border-default/70 bg-card/90">
      <CardContent className="min-w-0 space-y-4 p-4 [overflow-wrap:anywhere] sm:p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 space-y-2 sm:flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="max-w-full truncate text-lg font-semibold" title={name}>{name}</h3>
              <ShareDisplayStatusBadge status={displayStatus} />
              {service && <BundleHealth bundle={service.bundle} usage={service.usage} expired={service.expired} />}
              {apps.map(app => <Badge key={app} variant="outline">{t(`usage.appFilter.${app}`)}</Badge>)}
              {service?.account && service.account !== name && (
                <span className="text-sm text-muted-foreground">{service.account}</span>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
              {latest ? (
                <span title={new Date(latest).toLocaleString(getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language))}>
                  {t("share.recentUse", { time: formatRelativeTime(latest, Date.now(), t) })}
                </span>
              ) : recent?.length === 0 && (
                <span>{t(share.requestsCount > 0 ? "share.noRecentRequests" : "share.noRequests")}</span>
              )}
              <span>{t("share.requestsCount", { count: share.requestsCount })}</span>
              <span>{t("share.tokensUsed")} {usage}</span>
              {share.expiresAt && !isPermanentExpiry(share.expiresAt) && (
                <span>{t("share.expiresAt")} {formatUtcDateTime(share.expiresAt)}</span>
              )}
            </div>
            {!isUnlimitedTokenLimit(share.tokenLimit) && (
              <div
                className="h-2 overflow-hidden rounded-full bg-muted"
                role="progressbar"
                aria-label={t("share.tokensUsed")}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.round(ratio * 100)}
                aria-valuetext={usage}
              >
                <div
                  className={cn("h-2 rounded-full", ratio >= 1 ? "bg-danger" : ratio >= 0.8 ? "bg-warning" : "bg-blue-600 dark:bg-blue-400")}
                  style={{ width: `${ratio * 100}%` }}
                />
              </div>
            )}
            {share.subdomain && (
              <p className="text-xs text-muted-foreground [overflow-wrap:anywhere]">
                {t("share.shareSlug")} · <bdi>{share.subdomain}</bdi>
              </p>
            )}
            <ShareAccess share={share} onShowPeople={onShowPeople} />
          </div>

          <div className="ml-auto flex flex-wrap items-center gap-2 empty:hidden">
            {service?.onEdit && (
              <Button size="sm" onClick={() => {
                onCloseOverview?.();
                service.onEdit?.();
              }}>
                {t("share.editSharing")}
              </Button>
            )}
            {!readOnly && !hideRuntimeActions && standalone && canDisable ? (
              <Button
                variant="outline"
                size="sm"
                disabled={isBusy}
                onClick={() => onDisable(share)}
              >
                <Power className="h-4 w-4" />
                {t("share.disable")}
              </Button>
            ) : !readOnly && !hideRuntimeActions && standalone ? (
              <Button
                variant="outline"
                size="sm"
                disabled={isBusy || !canEnable}
                onClick={() => onEnable(share)}
              >
                <Play className="h-4 w-4" />
                {t("share.enable")}
              </Button>
            ) : null}
            {!readOnly && !hideRuntimeActions ? (
              <Button
                variant="outline"
                size="sm"
                disabled={isBusy}
                onClick={() => setResetConfirmOpen(true)}
              >
                <RotateCcw className="h-4 w-4" />
                {t("share.resetUsage")}
              </Button>
            ) : null}
            {!readOnly && !hideRuntimeActions && standalone ? (
              <Button
                variant="outline"
                size="sm"
                disabled={isBusy || !canDelete}
                className="text-destructive hover:text-destructive"
                onClick={() => onDelete(share)}
              >
                <Trash2 className="h-4 w-4" />
                {t("share.delete")}
              </Button>
            ) : null}
          </div>
        </div>

        <ShareRequestLogTable shareId={share.id} recent={recent} shareScoped={shareScoped} />
        <section className="space-y-3 border-t pt-3">
          <CollapsibleSectionHeader
            title={t("share.technicalInfo")}
            expanded={detailsOpen}
            onToggle={() => setDetailsOpen(open => !open)}
          />
          {detailsOpen && (
            <div className="grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-3">
              <ConnectInlineValue
                label={t("share.tunnelUrl")}
                copyLabel={t("common.copy")}
                value={tunnelDisplay.tunnelUrl}
                onCopy={() => void handleCopy(tunnelDisplay.tunnelUrl, "share.toast.copyUrl")}
              />
              <SummaryLine label={t("share.id")} value={share.id} />
              {share.createdAt && <SummaryLine label={t("share.createdAt")} value={formatUtcDateTime(share.createdAt)} />}
              <SummaryLine label={t("share.routerNode")} value={formatShareRouterDisplay(tunnelConfig.domain)} />
              <SummaryLine label={t("share.remotePort")} value={String(tunnelStatus?.remotePort || "-")} />
              <SummaryLine label={t("share.tunnelHealth")} value={t(`share.statuses.${tunnelRuntimeStatus}`)} />
              {tunnelStatus?.transportState && <SummaryLine label={t("share.transportState")} value={tunnelStatus.transportState} />}
              {tunnelStatus?.generation != null && <SummaryLine label={t("share.tunnelGeneration")} value={String(tunnelStatus.generation)} />}
              <SummaryLine label={t("share.ownerEmail")} value={share.ownerEmail || "-"} />
              <SummaryLine label={t("share.description")} value={share.description || "-"} />
              <SummaryLine
                label={t("share.parallelLimit")}
                value={isUnlimitedParallelLimit(share.parallelLimit) ? t("share.unlimited") : String(share.parallelLimit)}
              />
            </div>
          )}
        </section>
        <ConfirmDialog
          isOpen={resetConfirmOpen}
          title={t("share.resetUsage")}
          message={t("share.confirmResetUsageMessage")}
          confirmText={t("share.resetUsage")}
          confirmDisabled={isBusy}
          onCancel={() => setResetConfirmOpen(false)}
          onConfirm={async () => {
            await onResetUsage(share);
            setResetConfirmOpen(false);
          }}
        />
      </CardContent>
    </Card>
  );
}

function CollapsibleSectionHeader({
  title,
  expanded,
  onToggle,
}: {
  title: string;
  expanded: boolean;
  onToggle: () => void;
}) {
  const Icon = expanded ? ChevronDown : ChevronRight;
  return (
    <button
      type="button"
      aria-expanded={expanded}
      className="flex w-full items-center justify-between gap-3 rounded-md px-0 py-0 text-left text-sm font-semibold text-foreground"
      onClick={onToggle}
    >
      <span>{title}</span>
      <Icon className="h-4 w-4 text-muted-foreground" />
    </button>
  );
}

function ConnectInlineValue({
  label,
  copyLabel,
  value,
  onCopy,
}: {
  label: string;
  copyLabel: string;
  value: string;
  onCopy: () => void;
}) {
  return (
    <div className="min-w-0 rounded-md border border-border-default bg-background/60 px-3 py-2">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="mt-2 flex items-center justify-between gap-2">
        <div className="min-w-0 flex-1">
          <code className="block min-w-0 break-all text-xs">
            {value || "-"}
          </code>
        </div>
        <Button
          variant="ghost"
          size="icon"
          className="h-7 w-7 shrink-0"
          disabled={!value}
          aria-label={`${copyLabel} · ${label}`}
          title={copyLabel}
          onClick={onCopy}
        >
          <Copy className="h-3.5 w-3.5" />
        </Button>
      </div>
    </div>
  );
}

function SummaryLine({ label, value }: { label: string; value: string }) {
  return (
    <div className="min-w-0 rounded-md border border-border-default/70 bg-muted/10 px-3 py-2">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="mt-1 break-all text-sm">{value}</div>
    </div>
  );
}
