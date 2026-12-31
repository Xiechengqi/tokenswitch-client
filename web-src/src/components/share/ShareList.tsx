import type { ResolveShareService } from "@/server/providers/bundles/ProviderBundlesPage";
import { isShareRunning } from "@/utils/shareUtils";
import { useTranslation } from "react-i18next";
import type { ShareRecord, TunnelConfig, ShareTunnelStatus } from "@/lib/api";
import { Button } from "@/components/ui/button";
import { Card, CardContent } from "@/components/ui/card";
import { ShareCard } from "./ShareCard";

interface ShareListProps {
  shares: ShareRecord[];
  tunnelStatusMap: Record<string, ShareTunnelStatus | null | undefined>;
  tunnelConfig: TunnelConfig;
  tunnelConfigured: boolean;
  isLoading: boolean;
  error: string | null;
  pendingAction?: string | null;
  resolveService?: ResolveShareService;
  onCloseOverview?: () => void;
  shareScoped?: boolean;
  readOnly?: boolean;
  hideRuntimeActions?: boolean;
  onRetry: () => void;
  onDelete?: (share: ShareRecord) => void;
  onEnable?: (share: ShareRecord) => void;
  onDisable?: (share: ShareRecord) => void;
  onResetUsage?: (share: ShareRecord) => Promise<void> | void;
}

export function ShareList({
  shares,
  tunnelStatusMap,
  tunnelConfig,
  tunnelConfigured,
  isLoading,
  error,
  pendingAction,
  resolveService,
  onCloseOverview,
  shareScoped,
  readOnly = false,
  hideRuntimeActions = false,
  onRetry,
  onDelete,
  onEnable,
  onDisable,
  onResetUsage,
}: ShareListProps) {
  const { t } = useTranslation();

  if (error) {
    return (
      <Card className="border-red-500/30 bg-red-500/5">
        <CardContent className="flex flex-col items-start gap-4 px-6 py-6">
          <div>
            <div className="text-base font-medium">
              {t("share.error.title")}
            </div>
            <div className="mt-1 text-sm text-muted-foreground">{error}</div>
          </div>
          <Button variant="outline" onClick={onRetry}>
            {t("common.retry")}
          </Button>
        </CardContent>
      </Card>
    );
  }

  if (isLoading) {
    return (
      <div className="grid gap-4">
        {Array.from({ length: 3 }).map((_, index) => (
          <div
            key={index}
            className="h-52 animate-pulse rounded-2xl border border-border-default bg-muted/30"
          />
        ))}
      </div>
    );
  }

  if (shares.length === 0) {
    return (
      <Card className="border-dashed border-border-default/80 bg-muted/15">
        <CardContent className="flex flex-col items-center gap-4 px-6 py-12 text-center">
          <div className="space-y-2">
            <h3 className="text-xl font-semibold">{t("share.empty")}</h3>
            <p className="max-w-xl text-sm text-muted-foreground">
              {t("share.emptyDescription")}
            </p>
          </div>
        </CardContent>
      </Card>
    );
  }

  const rows = shares.map(share => {
    const runtime = tunnelStatusMap[share.id];
    const disconnected = share.status === "active" && Boolean(runtime) &&
      (runtime?.info?.healthy === false || (!runtime?.info && (runtime?.lastError || runtime?.tunnelStatus)));
    const syncFailed = share.routerSync?.status === "rejected" ||
      (!share.routerSync && Boolean(share.routerLastSyncError));
    const attention = Boolean(disconnected || syncFailed);
    const sharing = !attention && isShareRunning(share) &&
      (!share.routerSync || share.routerSync.status === "synced");
    return { share, attention, sharing, syncFailed, disconnected };
  });
  rows.sort((a, b) => Number(b.attention) - Number(a.attention));

  return (
    <div className="grid min-w-0 grid-cols-1 gap-4">
      <div className="text-sm text-muted-foreground">
        {t("share.listCount", { count: rows.filter(row => row.sharing).length })}
      </div>
      {rows.map(({ share, syncFailed, disconnected }) => (
        <ShareCard
          key={share.id}
          share={share}
          service={resolveService?.(share)}
          onCloseOverview={onCloseOverview}
          syncFailed={syncFailed}
          disconnected={Boolean(disconnected)}
          tunnelStatus={tunnelStatusMap[share.id]?.info}
          tunnelConfig={tunnelConfig}
          tunnelConfigured={tunnelConfigured}
          pendingAction={pendingAction}
          shareScoped={shareScoped}
          readOnly={readOnly}
          hideRuntimeActions={hideRuntimeActions}
          onDelete={onDelete ?? (() => undefined)}
          onEnable={onEnable ?? (() => undefined)}
          onDisable={onDisable ?? (() => undefined)}
          onResetUsage={onResetUsage ?? (() => undefined)}
        />
      ))}
    </div>
  );
}
