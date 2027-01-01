import { errorDetail, extractErrorMessage } from "@/utils/errorUtils";
import type { TFunction } from "i18next";
import type { ShareTunnelStatus } from "@/lib/api/share";

export function publicConnectionStopped(status?: string | null) {
  return status === "stopped";
}

export function waitingForConnection(error: unknown) {
  return errorDetail(error).includes("waiting for the Client control tunnel before restoring Shares");
}

export function connectionError(message: string | Error, t: TFunction) {
  return waitingForConnection(message)
    ? t("settings.share.clientTunnel.waiting")
    : extractErrorMessage(message);
}

export function publicConnectionLabel(status: ShareTunnelStatus | undefined, t: TFunction) {
  if (publicConnectionStopped(status?.tunnelStatus)) return t("settings.share.clientTunnel.stopped");
  if (status?.recoveryRequired) return t("settings.share.clientTunnel.recoveryRequired");
  if (status?.info?.healthy) return t("settings.share.clientTunnel.running");
  const phase = status?.tunnelStatus ?? "";
  // During a retry the actor carries the last failure into the next lease request.
  if (["starting", "connecting", "reconnecting", "waiting_client"].includes(phase) ||
      (!status?.lastError && ["leasing", "retrying"].includes(phase))) {
    return t("settings.share.clientTunnel.connecting");
  }
  return status?.lastError
    ? t("settings.share.clientTunnel.failed", { error: connectionError(status.lastError, t) })
    : t("settings.share.health.notConnected");
}
