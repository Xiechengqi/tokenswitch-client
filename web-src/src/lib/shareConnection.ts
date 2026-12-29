import { isShareRunning } from "@/utils/shareUtils";
import { readRouterAccessToken, routerAuthFetch } from "./routerAuth";
import { familyById } from "@/server/providerRegistry";
import { passthroughProbes } from "@/server/providers/bundles/bundleDraft";
import type { ProviderBundleView } from "./api/providers";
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
    isShareRunning(share) &&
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

// Compatible services can use the same protocol and provider type.
const officialProfiles: Record<App, string[]> = {
  claude: ["claude.official_oauth", "claude.anthropic_api_key"],
  codex: ["codex.openai_oauth", "codex.openai_api_key"],
  gemini: ["gemini.google_api_key"],
};

function setupModel(app: App, bundle?: ProviderBundleView) {
  const runtime = bundle?.surfaces[app]?.runtime;
  const policy = runtime?.modelPolicy;
  if (policy?.mode === "single") return {};
  const filter = policy?.requestFilter;
  // A cheap model picked for health checks is no advice on what to use.
  const autoProbe = bundle && passthroughProbes[bundle.familyId]?.[app];
  if (filter?.mode === "allowlist") {
    const test = runtime?.testModel;
    return { model: test && test !== autoProbe && filter.models.includes(test) ? test : filter.models[0] };
  }
  const profile = bundle && familyById(bundle.familyId)?.credentialProfileId;
  if (profile && officialProfiles[app].includes(profile)) return {};
  // Runtime probes may use a default that the user never saved.
  const model = bundle?.surfaceTestModels?.[app] ||
    (bundle?.testApp === app ? bundle.testModel : undefined);
  return model && model !== autoProbe && !filter?.models.includes(model) ? { model } : { modelHint: true };
}

export type SetupStep = { target: "toml" | "shell"; content: string };

export function configuration(
  info: ConnectInfo,
  { app, env }: Snippet,
  { bundle, windows = false, key = "••••••••" }: {
    bundle?: ProviderBundleView;
    windows?: boolean;
    key?: string;
  } = {},
) {
  const { model, modelHint } = setupModel(app, bundle);
  const base = env.GOOGLE_GEMINI_BASE_URL ??
    Object.entries(env).find(([name]) => name.endsWith("_BASE_URL"))?.[1] ?? info.tunnelUrl;
  const quote = (value: string) => "'" + value.replace(/'/g, windows ? "''" : "'\\''") + "'";
  const set = (name: string, value: string) =>
    (windows ? "$env:" : "export ") + name + "=" + quote(value);
  const steps: SetupStep[] = [];
  const commands: string[] = [];
  if (app === "codex") {
    const variable = "TOKENSWITCH_API_KEY";
    steps.push({
      target: "toml",
      content: [
        ...(model ? [`model = ${JSON.stringify(model)}`] : []),
        'model_provider = "tokenswitch"',
        "",
        "[model_providers.tokenswitch]",
        'name = "TokenSwitch"',
        'wire_api = "responses"',
        `env_key = "${variable}"`,
        `base_url = ${JSON.stringify(base)}`,
        `model_catalog_url = ${JSON.stringify(base + "/models")}`,
      ].join("\n"),
    });
    commands.push(set(variable, key), "codex");
  } else if (app === "claude") {
    commands.push(set("ANTHROPIC_BASE_URL", base), set("ANTHROPIC_AUTH_TOKEN", key));
    if (model) commands.push(set("ANTHROPIC_MODEL", model), set("ANTHROPIC_DEFAULT_HAIKU_MODEL", model));
    commands.push("claude");
  } else {
    commands.push(set("GOOGLE_GEMINI_BASE_URL", base), set("GEMINI_API_KEY", key),
      model ? "gemini -m " + quote(model) : "gemini");
  }
  steps.push({ target: "shell", content: commands.join("\n") });
  const curl = `${windows ? "curl.exe" : "curl"} -fsS ${quote(info.tunnelUrl + "/v1/models")} -H ${quote("Authorization: Bearer " + key)}`;
  return { base, steps, curl, modelHint };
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
