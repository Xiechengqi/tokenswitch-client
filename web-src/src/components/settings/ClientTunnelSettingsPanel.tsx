import { useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { connectionError, publicConnectionLabel, publicConnectionStopped } from "@/utils/publicConnection";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  useClientTunnelQuery,
  useSettingsQuery,
  useReconnectClientTunnelMutation,
  useRecheckClientTunnelMutation,
} from "@/lib/query";
import { copyText } from "@/lib/clipboard";
import { ShareOwnerChangeEmailDialog } from "@/components/share/ShareOwnerChangeEmailDialog";

export function ClientTunnelSettingsPanel() {
  const { t } = useTranslation();
  const { data: settings } = useSettingsQuery();
  const { data: clientTunnel } = useClientTunnelQuery();
  const recheck = useRecheckClientTunnelMutation();
  const reconnect = useReconnectClientTunnelMutation();
  const [ownerChangeOpen, setOwnerChangeOpen] = useState(false);
  const currentOwnerEmail = clientTunnel?.config?.ownerEmail?.trim() ?? "";
  const recoveryRequired = Boolean(clientTunnel?.status?.recoveryRequired);
  const stopped = publicConnectionStopped(clientTunnel?.status?.tunnelStatus);
  const statusLabel = publicConnectionLabel(clientTunnel?.status, t);
  const url = clientTunnel?.config?.tunnelUrl || clientTunnel?.config?.expectedUrl;

  return (
    <div className="space-y-4">
      <div className="grid min-w-0 grid-cols-1 gap-4 md:grid-cols-3">
        <div className="min-w-0 space-y-2">
          <div className="text-xs font-medium text-muted-foreground">
            {t("settings.share.clientTunnel.ownerEmail", {
              defaultValue: "归属邮箱",
            })}
          </div>
          <div className="flex flex-col gap-2 sm:flex-row sm:items-center md:flex-col md:items-stretch lg:flex-row lg:items-center">
            <Input
              className="h-9 min-w-0"
              type="email"
              value={currentOwnerEmail}
              disabled
              readOnly
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="h-auto min-h-8 max-w-full shrink-0 whitespace-normal py-1 [overflow-wrap:anywhere]"
              disabled={!currentOwnerEmail}
              onClick={() => setOwnerChangeOpen(true)}
            >
              {t("share.ownerChange.action", {
                defaultValue: "Change owner email",
              })}
            </Button>
          </div>
        </div>
        <div className="min-w-0 space-y-2">
          <div className="text-xs font-medium text-muted-foreground">
            {t("settings.share.clientTunnel.subdomain", {
              defaultValue: "Client Subdomain",
            })}
          </div>
          <Input
            className="h-9 min-w-0"
            value={clientTunnel?.config?.subdomain?.trim() ?? ""}
            disabled
            readOnly
          />
        </div>
        <div className="min-w-0 space-y-2">
          <div className="text-xs font-medium text-muted-foreground">
            {t("settings.share.clientTunnel.url", {
              defaultValue: "网页地址",
            })}
          </div>
          <button
            type="button"
            className="block max-w-full truncate text-left text-sm underline-offset-4 hover:underline disabled:opacity-50"
            disabled={!url}
            onClick={() => {
              if (!url) return;
              void copyText(url).then(() =>
                toast.success(t("common.copied", { defaultValue: "已复制" })),
              );
            }}
          >
            {url ?? "-"}
          </button>
        </div>
      </div>

      <div className="min-w-0 space-y-1 text-sm [overflow-wrap:anywhere]">
        <div className="text-xs font-medium text-muted-foreground">
          {t("settings.share.clientTunnel.router")}
        </div>
        <div dir="ltr">{settings?.shareRouterDomain?.trim() || "-"}</div>
        <p className="text-xs text-muted-foreground">
          {t("settings.share.clientTunnel.routerHint")}
        </p>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <span className="min-w-0 text-xs text-muted-foreground [overflow-wrap:anywhere]" role="status">
          {statusLabel}
        </span>
        <Button
          size="sm"
          disabled={!clientTunnel || stopped || recheck.isPending || reconnect.isPending}
          onClick={() => recoveryRequired ? recheck.mutate() : reconnect.mutate()}
        >
          {recoveryRequired ? t("settings.share.clientTunnel.recheckRecovery")
            : t("settings.share.clientTunnel.reconnect")}
        </Button>
      </div>
      {recoveryRequired && (
        <div className="rounded-lg border border-amber-500/25 bg-amber-500/5 p-3 text-sm text-muted-foreground">
          <p>{t("settings.share.clientTunnel.recoveryHint")}</p>
          {clientTunnel?.status?.lastError && (
            <details className="mt-2 text-xs">
              <summary className="cursor-pointer">
                {t("settings.share.clientTunnel.errorDetails")}
              </summary>
              <p className="mt-2 [overflow-wrap:anywhere]">{connectionError(clientTunnel.status.lastError, t)}</p>
            </details>
          )}
        </div>
      )}
      <ShareOwnerChangeEmailDialog
        open={ownerChangeOpen}
        currentEmail={currentOwnerEmail || null}
        onOpenChange={setOwnerChangeOpen}
      />
    </div>
  );
}
