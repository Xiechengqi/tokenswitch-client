import { isShareRunning } from "@/utils/shareUtils";
import { readRouterAccessToken, routerAuthFetch } from "./routerAuth";
import { familyById } from "@/server/providerRegistry";
import { passthroughProbes } from "@/server/providers/bundles/bundleDraft";
import type { ProviderBundleView, RequestModelFilter } from "./api/providers";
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

// Only an existing connection may wait for a retry. A rejection or a
// missing Router registration is not an in-progress sync.
export function isConnectionPending(share: ShareRecord) {
  return share.routerSync?.status === "pending" && canConnect({ ...share, routerSync: undefined });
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

export function allowsModel(filter: RequestModelFilter | undefined, id: string) {
  return !filter || filter.models.includes(id.trim()) === (filter.mode === "allowlist");
}

function setupModel(app: App, bundle?: ProviderBundleView, selected?: string) {
  const runtime = bundle?.surfaces[app]?.runtime;
  const policy = runtime?.modelPolicy;
  if (policy?.mode === "single") return {};
  const filter = policy?.requestFilter;
  if (selected) return { model: selected };
  // A cheap model picked for health checks is no advice on what to use.
  const autoProbe = bundle && passthroughProbes[bundle.familyId]?.[app];
  if (filter?.mode === "allowlist") {
    const test = runtime?.testModel;
    return { model: test && test !== autoProbe && filter.models.includes(test) ? test : filter.models[0] };
  }
  const profile = bundle && familyById(bundle.familyId)?.credentialProfileId;
  if (profile && officialProfiles[app].includes(profile)) return {};
  if (selected === "") return { modelHint: true };
  // Runtime probes may use a default that the user never saved.
  const model = bundle?.surfaceTestModels?.[app] ||
    (bundle?.testApp === app ? bundle.testModel : undefined);
  return model && model !== autoProbe && !filter?.models.includes(model) ? { model } : { modelHint: true };
}

function shouldPinClaudeAliases(model: string, familyId?: string, filter?: RequestModelFilter) {
  // Zen hides the picker but setupModel can still return a saved model.
  if (familyId === "family.opencode_zen") return false;
  if (filter?.mode === "allowlist") return true;

  // Only compare the spelling here. Always write the original request ID.
  const base = familyId === "family.openrouter" ? model.split(":", 1)[0] : model;
  let id = base.replace(/\[1m\]$/i, "");
  // claude_oauth_model_alias only recognizes Opus and Sonnet 5.6.
  if (familyId === "family.claude_oauth" && /^(?:anthropic\/)?claude-(opus|sonnet)-5[.-]6$/.test(id)) {
    return false;
  }
  if (familyId === "family.openrouter" || familyId === "family.github_copilot" ||
      familyId === "family.kiro_oauth" || familyId === "family.amazon_q_oauth") {
    id = id.slice(id.lastIndexOf("/") + 1).replace(".", "-").replace(/-1m$/i, "");
  }
  id = id.replace(/-(\d{8}|latest)$/, "");
  return !/^claude-(opus|sonnet|haiku|fable|mythos)-\d+(-\d+)?$/i.test(id)
    && !/^claude-\d+(-\d+)?-(opus|sonnet|haiku)$/i.test(id);
}

export type SetupStep = {
  target: "toml" | "settings" | "env" | "shell";
  path?: string;
  needsKey: boolean;
  content: string;
};

function dotenv(name: string, value: string) {
  // File quoting is independent of the shell. Double quotes expand \n and \r.
  if (!value.includes("'")) return name + "='" + value + "'";
  if (/("|\\[nr])/.test(value) && !value.includes("`")) return name + "=`" + value + "`";
  return name + '="' + value + '"';
}

export function configuration(
  info: ConnectInfo,
  { app, env }: Snippet,
  { bundle, model: selected, webSearch = false, windows = false, once = false, key = "••••••••" }: {
    /** Undefined keeps the saved default. An empty string explicitly leaves it to the tool. */
    model?: string;
    webSearch?: boolean;
    bundle?: ProviderBundleView;
    windows?: boolean;
    once?: boolean;
    key?: string;
  } = {},
) {
  const policy = bundle?.surfaces[app]?.runtime?.modelPolicy;
  const filter = policy?.mode === "passthrough" ? policy.requestFilter : undefined;
  const invalidModel = selected !== undefined && !allowsModel(filter, selected);
  const { model, modelHint } = setupModel(app, bundle, invalidModel ? undefined : selected?.trim());
  const pinClaudeAliases = app === "claude" && !!model && shouldPinClaudeAliases(model, bundle?.familyId, filter);
  const base = env.GOOGLE_GEMINI_BASE_URL ??
    Object.entries(env).find(([name]) => name.endsWith("_BASE_URL"))?.[1] ?? info.tunnelUrl;
  const quote = (value: string) => "'" + value.replace(/'/g, windows ? "''" : "'\\''") + "'";
  const set = (name: string, value: string) =>
    (windows ? "$env:" : "export ") + name + "=" + quote(value);
  const steps: SetupStep[] = [];
  const file = (target: "toml" | "settings" | "env", content: string, needsKey: boolean) => {
    const name = { toml: "config.toml", settings: "settings.json", env: ".env" }[target];
    const path = windows ? `%USERPROFILE%\\.${app}\\${name}` : `~/.${app}/${name}`;
    steps.push({ target, path, needsKey, content });
  };
  const commands: string[] = [];
  if (app === "codex") {
    const variable = once ? "TOKENSWITCH_ONCE_KEY" : "TOKENSWITCH_API_KEY";
    const provider = Object.entries({
      name: "TokenSwitch",
      wire_api: "responses",
      env_key: variable,
      base_url: base,
      model_catalog_url: base + "/models",
    });
    if (once) {
      const overrides = [
        "model_provider=tokenswitch",
        ...(webSearch ? [] : ["web_search=disabled"]),
        ...provider.map(([name, value]) => `model_providers.tokenswitch.${name}=${value}`),
      ];
      if (model) {
        // Codex parses -c values as TOML first. Preserve numeric and boolean IDs as strings.
        const literal = /^(true|false|[+-]?(inf|nan|\d[\d_.eE+-]*))$/.test(model);
        // A typed ID can itself be valid TOML (e.g. an array or a quoted string).
        const quoted = selected !== undefined && !/^[a-zA-Z0-9_.:/-]+$/.test(model);
        overrides.push("model=" + (literal ? `'${model}'` : quoted ? JSON.stringify(model) : model));
      }
      commands.push(set(variable, key), "codex -c " + overrides.map(quote).join(" -c "));
    } else {
      file("toml", [
        ...(model ? [`model = ${JSON.stringify(model)}`] : []),
        'model_provider = "tokenswitch"',
        ...(webSearch ? [] : ['web_search = "disabled"']),
        "",
        "[model_providers.tokenswitch]",
        ...provider.map(([name, value]) => `${name} = ${JSON.stringify(value)}`),
      ].join("\n"), false);
      file("env", dotenv(variable, key), true);
    }
  } else if (app === "claude") {
    const aliasModel = pinClaudeAliases ? model : undefined;
    const settings = {
      ANTHROPIC_BASE_URL: base,
      ANTHROPIC_AUTH_TOKEN: key,
      ANTHROPIC_MODEL: model,
      ANTHROPIC_DEFAULT_HAIKU_MODEL: model,
      ANTHROPIC_DEFAULT_OPUS_MODEL: aliasModel,
      ANTHROPIC_DEFAULT_SONNET_MODEL: aliasModel,
      ANTHROPIC_DEFAULT_FABLE_MODEL: aliasModel,
    };
    if (once) {
      for (const [name, value] of Object.entries(settings)) {
        if (value) commands.push(set(name, value));
      }
      commands.push("claude");
    } else {
      file("settings", JSON.stringify({ env: settings }, null, 2), true);
    }
  } else if (once) {
    commands.push(set("GOOGLE_GEMINI_BASE_URL", base), set("GEMINI_API_KEY", key),
      model ? "gemini -m " + quote(model) : "gemini");
  } else {
    const security = { auth: { selectedType: "gemini-api-key" } };
    file("settings", JSON.stringify({ security }, null, 2), false);
    file("env", [
      dotenv("GOOGLE_GEMINI_BASE_URL", base),
      dotenv("GEMINI_API_KEY", key),
      ...(model ? [dotenv("GEMINI_MODEL", model)] : []),
    ].join("\n"), true);
  }
  steps.push({ target: "shell", content: once ? commands.join("\n") : app, needsKey: once });
  const curl = `${windows ? "curl.exe" : "curl"} -fsS ${quote(info.tunnelUrl + "/v1/models")} -H ${quote("Authorization: Bearer " + key)}`;
  return { base, steps, curl, model, modelHint, invalidModel, pinClaudeAliases };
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
