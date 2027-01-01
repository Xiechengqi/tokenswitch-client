import { apiFetch } from "./runtime";
import { httpResponseError } from "./providerErrors";
import { isRemoteWebMode } from "./api/auth";

export type ClientAction = "shutdown" | "uninstall";
export type ClientPlan = {
  label: string;
  revision: number;
  operationId: string;
  listed: boolean;
  online: boolean;
  cleanupLocal: boolean;
  shareCount: number;
};
export type ClientResult = {
  action: ClientAction;
  label: string;
  operationId: string;
  removal?: "completed" | "retained" | "pending";
  cleanup?: "requested" | "accepted" | "failed" | "completed" | "unknown";
  poll?: string;
};
export const CLIENT_STOPPING = "tokenswitch-client-stopping";

export async function lifecycleRequest<T>(
  path: "preview" | ClientAction,
  payload: object,
  signal?: AbortSignal,
): Promise<T> {
  const response = await apiFetch(`/web-api/lifecycle/${path}`, {
    method: "POST",
    cache: "no-store",
    redirect: "error",
    signal: signal ?? AbortSignal.timeout(50_000),
    headers: { "content-type": "application/json" },
    body: JSON.stringify(payload),
  });
  const data = await response.json().catch(() => null);
  if (!response.ok || !data?.operationId) {
    const error = httpResponseError(data, response.status);
    error.name = data?.code ?? "Error";
    throw error;
  }
  return data;
}

export async function cleanupStatus(result: ClientResult, signal: AbortSignal) {
  if (!result.poll || !isRemoteWebMode()) return;
  // The public route can disappear between submission and the cleanup receipt.
  // Only ever send the short-lived, read-only operation proof to the Router.
  const response = await fetch(
    `/web-api/lifecycle/operations/${encodeURIComponent(result.operationId)}`,
    {
      cache: "no-store",
      credentials: "omit",
      redirect: "error",
      signal,
      headers: { "x-client-operation": result.poll },
    },
  );
  if (response.ok) {
    const data = await response.json();
    if (
      data.operationId === result.operationId &&
      data.action === result.action
    )
      return data as ClientResult;
  }
}

export async function downloadOwnerBackup() {
  const response = await apiFetch("/web-api/owner/backup", {
    method: "POST",
    cache: "no-store",
    redirect: "error",
  });
  if (
    !response.ok ||
    !response.headers.get("content-type")?.startsWith("application/zip")
  )
    throw new Error("backup");
  const link = document.createElement("a");
  link.href = URL.createObjectURL(await response.blob());
  link.download = `tokenswitch-workspace-${Date.now()}.zip`;
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
