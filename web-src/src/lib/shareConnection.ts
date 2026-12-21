import { readRouterAccessToken, routerAuthFetch } from "./routerAuth";
import type { ConnectInfo, ShareRecord } from "./api/share";

export type App = "codex" | "claude" | "gemini";
export type Action = "key" | "models" | "refresh" | "test" | "zenTestProbes";
export type Snippet = ConnectInfo["snippets"][number];
export type ConnectionResult = {
  providerId?: string;
  choices?: { id: string; probe: { requestedModel: string } }[];
  shareScoped?: boolean;
  apiToken?: string;
  apps?: { app: App; state: string; models: { id: string }[] }[];
  success?: boolean;
  status?: number;
  durationMs?: number;
  failure?: string;
};

export function canConnect(share?: ShareRecord): boolean {
  return (
    !!share &&
    share.status === "active" &&
    !!share.subdomain &&
    (!share.routerSync || share.routerSync.status === "synced")
  );
}

export function shareLink(info: ConnectInfo) {
  const url = new URL("https://" + info.routerDomain);
  url.searchParams.set("focusKind", "share");
  url.searchParams.set("focusId", info.shareId);
  return url.href;
}

function quote(value: string) {
  return "'" + value.replace(/'/g, "'\\''") + "'";
}

export function configuration(
  info: ConnectInfo,
  snippet: Snippet,
  key = "••••••••",
) {
  const env = Object.entries(snippet.env);
  const base =
    env.find(([name]) => name.endsWith("_BASE_URL"))?.[1] ?? info.tunnelUrl;
  const shell = env
    .map(
      ([name, value]) =>
        `export ${name}=${quote(value === "<user_api_token>" ? key : value)}`,
    )
    .join("\n");
  const toml =
    snippet.app === "codex"
      ? [
          'model_provider = "tokenswitch"',
          "",
          "[model_providers.tokenswitch]",
          'name = "TokenSwitch"',
          'wire_api = "responses"',
          'env_key = "OPENAI_API_KEY"',
          `base_url = ${JSON.stringify(base)}`,
          `model_catalog_url = ${JSON.stringify(base + "/models")}`,
        ].join("\n")
      : null;
  const curl = `curl -fsS ${quote(info.tunnelUrl + "/v1/models")} -H ${quote("Authorization: Bearer " + key)}`;
  return { base, shell, toml, curl };
}

export class ConnectionActionError extends Error {
  constructor(readonly status: number) {
    super(String(status));
  }
}

// Keep plaintext out of query caches. A late response must never reach a new session.
export async function connectionAction(
  info: ConnectInfo,
  app: App,
  action: Action,
  signal: AbortSignal,
  zenProbeId?: string,
) {
  const actor = readRouterAccessToken();
  const response = await routerAuthFetch("/web-api/router/share-connection", {
    method: "POST",
    cache: "no-store",
    redirect: "error",
    signal,
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      shareId: info.shareId,
      subdomain: info.subdomain,
      app,
      action,
      zenProbeId,
    }),
  });
  if (!response.ok) throw new ConnectionActionError(response.status);
  const result: ConnectionResult = await response.json();
  if (signal.aborted || actor !== readRouterAccessToken())
    throw new DOMException("Session changed", "AbortError");
  return result;
}
