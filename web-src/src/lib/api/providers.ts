import { invokeCommand, jsonFetch } from "@/lib/runtime";
import type { Provider } from "@/types";
import type { CoreProviderApp } from "@/server/providerRegistry";
import type { CodeBuddySite } from "./auth";

export interface ProviderSortUpdate {
  id: string;
  sortIndex: number;
}

export type BuddyProviderType = "codebuddy_oauth" | "workbuddy_oauth";

export interface ZenModelCatalog {
  source: "opencode_zen_live_model_catalog";
  fetchedAtMs: number;
  stale: boolean;
  models: Array<{
    id: string;
    upstreamModel: string;
    displayName: string;
    modelType: string;
    pricing: "free" | "paid" | "unknown";
    pricingSource: "upstream_declared" | "legacy_id" | "unspecified";
    selectable: boolean;
    unavailableReason: "unsupported_model_type" | "paid_model" | "pricing_unknown" | "unsupported_protocol" | null;
    protocol: "chat" | "responses" | "messages" | null;
    contextWindow: number | null;
    maxOutputTokens: number | null;
    capabilities?: {
      tools: boolean | null; strictTools: boolean | null; toolChoices: string[];
      reasoning: boolean | null; reasoningToggle: boolean | null; reasoningEfforts: string[];
      structuredOutput: boolean | null; temperature: boolean | null;
      topP: boolean | null; topK: boolean | null; inputModalities: string[];
    };
    effectiveCapabilities?: {
      text: boolean; tools: boolean; images: boolean; reasoningEfforts: string[];
      imageExpiresAtMs?: number;
      observations?: {
        version: string;
        history: Array<{
          operation: "text" | "tool_call" | "tool_roundtrip"; source: "traffic" | "probe";
          atMs: number; expiresAtMs: number; firstTokenMs: number | null;
          sampleCount?: number;
          medianFirstTokenMs?: number | null;
          stages?: Partial<Record<"runtimeMs" | "queueMs" | "headersMs" | "firstOutputMs" | "totalMs", number | null>>;
        }>;
        cooldowns: Array<{
          scope: "public_lane" | "model" | "request_profile"; cause: string; startedAtMs: number; untilMs: number;
        }>;
      };
      structuredOutput: boolean; verification: "fixture_verified"; liveState: "live_pending";
    };
  }>;
}

export interface SavedModelScope {
  app: CoreProviderApp;
  providerId: string;
  providerRevision: number;
  runtimeFingerprint: string;
}

export interface SavedProviderModels {
  scope: SavedModelScope;
  source: string;
  fetchedAtMs: number | null;
  stale: boolean;
  models: Array<{ id: string; upstreamModel: string; displayName?: string | null; capabilitiesUnverified?: boolean }>;
}

export interface OAuthModelMenuScope {
  familyId: string;
  accountId: string;
  authIdentityGeneration: number;
  saved: SavedModelScope[];
}

export interface OAuthModelMenuItem {
  reasoningEfforts?: string[];
  rateMultiplier?: number;
  rateUnit?: string;
  id: string;
  upstreamModel: string;
  displayName: string | null;
  note: "directory_only" | "not_selectable" | "plan_unverified" | "reference" | null;
  upstreamDefault: boolean;
}

export interface OAuthModelMenu {
  scope: OAuthModelMenuScope;
  status: "ready" | "empty" | "stale" | "diagnostic" | "suggestions" |
    "auth_failed" | "rate_limited" | "incomplete" | "unavailable" | "unsupported";
  source: string | null;
  fetchedAtMs: number | null;
  suggestions: OAuthModelMenuItem[];
  suggestionCatalog?: {
    source: string;
    wireProfileId: string;
    claudeCodeVersion: string;
    fetchedAtMs: number;
  } | null;
  apps: Partial<Record<CoreProviderApp, {
    fixed: OAuthModelMenuItem[] | null;
    test: OAuthModelMenuItem[] | null;
    request?: OAuthModelMenuItem[] | null;
    diagnostic: OAuthModelMenuItem[];
  }>>;
}

export interface DevinAccountModels {
  accountId: string;
  authIdentityGeneration: number;
  models: Array<{ id: string; displayName: string; effort: string | null }>;
  source: string;
  stale: boolean;
  fetchedAtMs: number | null;
}

export interface BuddyDiscoveryRow {
  id: string;
  displayName?: string | null;
  contextWindow?: number | null;
  productChannel?: boolean;
  comparisonChannel?: boolean;
  reason: "not_reviewed_by_server" | "upstream_disabled" | "not_enabled_for_generation_identity"
    | "missing_metadata" | "unsupported_capability" | "comparison_only";
}

export interface BuddyAccountModels {
  discovery?: {
    site: "cn" | "intl";
    revision: string;
    comparisonRevision: string;
    agent: string;
    legacy: boolean;
    total: number;
    active: string[];
    rows: BuddyDiscoveryRow[];
    comparison?: { available: false } | { available: true; total: number; added: string[]; removed: string[]; capabilityDrift?: string[] };
  } | null;
  pricing?: Record<string, {
    rate: number | null; floating: boolean; tier: string | null;
    offers: { label: string | null; rate: number | null; windows: string[]; timezone: string | null; from: string | null; until: string | null }[];
  }>;
  providerType: BuddyProviderType;
  accountId: string;
  authIdentityGeneration: number;
  catalogExclusions?: { upstream_disabled: number; not_enabled_for_generation_identity: number; not_reviewed_by_server: number; unsupported_capability?: number };
  models: Array<{ id: string; upstreamModel: string; displayName?: string;
    raw?: { observation?: {
      outcome: "succeeded" | "model_unavailable" | "permission_denied" | "account_limited" | "rate_limited";
      observedAtMs: number; cooldownUntilMs?: number | null;
    } | null; capabilities?: { images?: boolean; tools?: boolean; contextWindow?: number | null; reasoning?: boolean;
      reasoningCapabilityKnown?: boolean; reasoningEfforts?: string[];
      selectable?: boolean;
      unavailableReason?: "cooldown" | "unknown_reasoning_capability" | "missing_reasoning_default" | null;
      reasoningDefault?: string | null; reasoningDefaultSource?: string | null;
      reasoningPolicy?: "buddy_upstream_default_v1" } } }>;
  source: string;
  stale: boolean;
  fetchedAtMs: number;
}

export interface ProviderInferenceTestResponse {
  ok: boolean;
  operation:
    | "image_generation"
    | "image_edit"
    | "video_generation"
    | "voice_probe"
    | "tts_probe"
    | "stt_probe"
    | "realtime_probe";
  statusCode: number;
  latencyMs: number;
  contentType?: string;
  bodyText: string;
  bodyTruncated: boolean;
}

export type ProviderUpstreamProtocol =
  | "anthropic_messages"
  | "open_ai_chat"
  | "open_ai_responses"
  | "gemini_native";

export type ProviderAuthScheme =
  | "none"
  | "api_key"
  | "bearer"
  | "oauth"
  | "ollama_signature"
  | "aws_sig_v4"
  | "custom_header"
  | "query";

export interface RequestModelFilter {
  mode: "allowlist" | "denylist";
  models: string[];
}

export type ProviderModelPolicy = "passthrough" | "single";
export type ProviderModelPolicyScope = "global" | "per_app";
export type ProviderModelPolicySource =
  | "bundle_global"
  | "app_independent"
  | "profile_fixed";

export interface ProviderTransportOverrides {
  timeoutMs?: number;
  streamFirstByteTimeoutMs?: number;
  streamIdleTimeoutMs?: number;
}

export interface ProviderRequestDefaults {
  requestTimeoutSeconds: number;
  streamFirstByteTimeoutSeconds: number;
  streamIdleTimeoutSeconds: number;
}

export interface ProviderHealthCheckConfig {
  timeoutSeconds: number;
  maxRetries: number;
  degradedThresholdSeconds: number;
  testModels: Record<CoreProviderApp, string>;
}

export interface ProviderCustomBinding {
  upstreamProtocol: ProviderUpstreamProtocol;
  authScheme: ProviderAuthScheme;
}

export interface ProviderIdentityView {
  status:
    | "bound"
    | "profile_upgrade_available"
    | "adoption_available"
    | "legacy_compat"
    | "needs_attention";
  suggestedProfileId?: string;
  currentProfileSchemaRevision?: number;
  warning?: string;
}

export type CodingPlanQuotaAdapter =
  | "kimi"
  | "zhipu"
  | "minimax"
  | "mimo"
  | "volcengine"
  | "unavailable";

export interface ProviderRuntimeCodingPlan {
  contractRevision: number;
  fixedOrigin: string;
  protocol: ProviderUpstreamProtocol;
  inferenceCredentialSlot: string;
  inferenceAuthScheme: ProviderAuthScheme;
  routes: Partial<
    Record<
      | "claude_messages"
      | "claude_count_tokens"
      | "codex_chat_completions"
      | "codex_responses",
      string
    >
  >;
  models: Array<{
    id: string;
    displayName: string;
    contextWindow: number;
    inputModalities: Array<"text" | "image">;
  }>;
  quota: {
    adapter: CodingPlanQuotaAdapter;
    endpoint?: string;
    credentialSlots: Array<{
      role: "inference_credential" | "access_key_id" | "secret_access_key";
      slot: string;
    }>;
    cacheTtlMs: number;
    staleTtlMs: number;
  };
  cacheTokens: "input_includes_cached" | "input_excludes_cached";
  stream: {
    format: "anthropic_sse" | "open_ai_chat_sse" | "open_ai_responses_sse";
    terminalEvent: string;
    errorBeforeTerminalIsFatal: boolean;
  };
  error: {
    envelope: "anthropic" | "open_ai";
    retrySameCredentialOnceOn401: boolean;
    retryAfterCommit: boolean;
  };
  pricing: {
    evidence: "flat_rate_subscription_no_usd";
    source: string;
    capturedAt: string;
  };
}

export interface ProviderRuntimePlan {
  providerKey: { app: CoreProviderApp; providerId: string };
  providerRevision: number;
  profileId: string;
  profileSchemaRevision: number;
  driverId: string;
  driverContractRevision: number;
  endpoint: string;
  upstreamProtocol: string;
  outboundIdentityPolicy: unknown;
  reasoningPolicy?: "buddy_upstream_default_v1";
  authRef: unknown;
  modelPolicy:
    | { mode: "passthrough"; requestFilter?: RequestModelFilter }
    | { mode: "single"; upstreamModel: string };
  codingPlan?: ProviderRuntimeCodingPlan;
  testModel?: string;
  probePolicyFingerprint: string;
  awsRegion?: string;
  mediaPolicy?: unknown;
  transportPolicy: {
    timeoutMs: number;
    streamFirstByteTimeoutMs?: number;
    streamIdleTimeoutMs?: number;
    redirectPolicy: string;
    directConnection: boolean;
  };
  extraHeaders?: Array<{ name: string; credentialSlot: string }>;
  driverOptions: Record<string, unknown>;
  configurationState: "ready" | "legacy_compat" | "needs_attention";
  warnings?: string[];
  runtimeFingerprint: string;
}

export type CodingPlanQuotaState =
  | "supported"
  | "stale"
  | "unknown"
  | "unavailable";

export type CodingPlanQuotaReason =
  | "no_quota_api"
  | "usage_key_missing"
  | "plan_key_missing"
  | "key_rejected"
  | "permission_denied"
  | "service_busy"
  | "model_balances_only"
  | "unreadable";

export interface CodingPlanQuotaWindow {
  kind: "five_hour" | "daily" | "weekly" | "monthly" | "other";
  scope?: string;
  utilization: number;
  resetsAtMs?: number;
  used?: number;
  limit?: number;
  unit?: string;
}

export interface CodingPlanQuotaSnapshot {
  providerKey: { app: CoreProviderApp; providerId: string };
  providerRevision: number;
  credentialGeneration: number;
  runtimeFingerprint: string;
  profileId: string;
  source: "live" | "fresh_cache" | "stale_cache" | "contract";
  quota: {
    state: CodingPlanQuotaState;
    windows: CodingPlanQuotaWindow[];
    plan?: string;
    observedAtMs?: number;
    staleSinceMs?: number;
    reason?: string;
    reasonCode?: CodingPlanQuotaReason;
  };
}

export type OllamaCloudSnapshotSource =
  | "live"
  | "fresh_cache"
  | "stale_cache"
  | "configuration";
export type OllamaCloudSnapshotStatus =
  | "complete"
  | "partial"
  | "stale"
  | "error"
  | "unconfigured";
export type OllamaCloudSectionState =
  | "available"
  | "stale"
  | "error"
  | "unavailable";
export type OllamaCloudErrorKind =
  | "authentication"
  | "rate_limited"
  | "transient"
  | "invalid_response"
  | "not_configured";

export interface OllamaCloudSection<T> {
  state: OllamaCloudSectionState;
  data?: T;
  observedAtMs?: number;
  staleSinceMs?: number;
  errorKind?: OllamaCloudErrorKind;
  reason?: string;
  retryAfterMs?: number;
}

export interface OllamaCloudAccountView {
  id?: string;
  email?: string;
  name?: string;
  firstName?: string;
  lastName?: string;
  avatarUrl?: string;
  plan?: string;
  createdAtMs?: number;
}

export interface OllamaCloudModelUsage {
  name: string;
  requestCount: number;
}

export interface OllamaCloudUsageWindow {
  kind: "session" | "weekly";
  utilization: number;
  models: OllamaCloudModelUsage[];
  modelsTruncated: boolean;
}

export interface OllamaCloudActivityView {
  cost?: string;
  period?: {
    kind: string;
    startingAtMs?: number;
    endingAtMs?: number;
  };
  models: OllamaCloudModelUsage[];
  modelsTruncated: boolean;
}

export interface OllamaUsageCounts {
  request_count: number;
  usage_usd?: number;
  input_tokens?: number;
  cached_input_tokens?: number;
  output_tokens?: number;
}

export interface OllamaUsageTotals extends OllamaUsageCounts {
  groups?: Array<OllamaUsageCounts & { model: string }>;
  remainder?: OllamaUsageCounts;
}

export interface OllamaUsageHistory {
  range: string;
  scope: string;
  granularity: string;
  from: string;
  until: string;
  totals: OllamaUsageTotals;
  buckets: Array<OllamaUsageTotals & { from: string; until: string; partial: boolean }>;
}

interface OllamaBalanceWindow {
  remainingPercent: number;
  resetsAt: string;
}

export interface OllamaCloudBalance {
  included?:
    | { kind: "credits"; balanceUsd: number; allowanceUsd: number; from: string; until: string }
    | { kind: "windows"; session?: OllamaBalanceWindow; weekly?: OllamaBalanceWindow };
  purchasedUsd: number;
}

export interface OllamaDeviceStatus {
  status: "unconfigured" | "pending" | "connected";
  providerRevision: number;
  credentialGeneration: number;
  accountId?: string;
  connectUrl?: string;
}
export interface OllamaCloudUsageView {
  history?: OllamaUsageHistory;
  limits: OllamaCloudUsageWindow[];
  activity?: OllamaCloudActivityView;
}

export interface OllamaCloudSnapshot {
  providerKey: { app: CoreProviderApp; providerId: string };
  providerRevision: number;
  credentialSourceKey: { app: CoreProviderApp; providerId: string };
  credentialGeneration: number;
  source: OllamaCloudSnapshotSource;
  status: OllamaCloudSnapshotStatus;
  account: OllamaCloudSection<OllamaCloudAccountView>;
  usage: OllamaCloudSection<OllamaCloudUsageView>;
  balance?: OllamaCloudSection<OllamaCloudBalance>;
}

export interface ProviderResource {
  app: "claude" | "codex" | "gemini";
  provider: Provider;
  providerType: string;
  providerTypeId: string;
  revision: number;
  profileId?: string;
  profileSchemaRevision?: number;
  customBinding?: ProviderCustomBinding;
  identity: ProviderIdentityView;
  orderIndex?: number;
  credentialConfigured: boolean;
  credentialSlots: string[];
  cursorAccount?: {
    label?: string;
    email?: string;
    name?: string;
    credentialName?: string;
    subscriptionLevel?: string;
  };
  runtime?: ProviderRuntimePlan;
}

export interface ProviderBundleView {
  id: string;
  familyId: string;
  revision: number;
  name: string;
  websiteUrl?: string;
  notes?: string;
  icon?: string;
  iconColor?: string;
  buddyLoginSite?: CodeBuddySite;
  modelPolicyScope: ProviderModelPolicyScope;
  testApp: CoreProviderApp;
  testModel?: string;
  surfaceTestModels: Partial<Record<CoreProviderApp, string>>;
  transport: ProviderTransportOverrides;
  supportedApps: CoreProviderApp[];
  enabledApps: CoreProviderApp[];
  credentialConfigured: boolean;
  credentialSlots: string[];
  surfaces: Partial<Record<CoreProviderApp, ProviderResource>>;
}

export interface ProviderBundleSurfaceWriteDraft {
  app: CoreProviderApp;
  enabled: boolean;
  profileId: string;
  modelPolicy?: ProviderModelPolicy;
  requestFilter?: RequestModelFilter;
  upstreamModel?: string;
  endpoint?: string;
  driverOptions?: {
    apiKeyField?: string;
    customUserAgent?: string;
    codexFastMode?: boolean;
    codexServiceTier?: "standard" | "priority" | "ultrafast" | "passthrough";
    codexImageGenerationEnabled?: boolean;
    codexChatImageAutoInject?: boolean;
    codexImagesApiEnabled?: boolean;
    codexChatImageMode?: "disabled" | "explicit" | "auto";
    codexImageResponsesModel?: string;
    codexImageTransport?: "responses" | "images";
    grokImageGenerationEnabled?: boolean;
    grokImageEditEnabled?: boolean;
    grokVideoGenerationEnabled?: boolean;
    codexWebsocketEnabled?: boolean;
    codexUpstreamWebsocketEnabled?: boolean;
    codexResponsesKeepaliveIntervalMs?: number;
    codexRoutingHintEnabled?: boolean;
    traeToolSimulationEnabled?: boolean;
  };
  extraHeaders?: string[];
  customBinding?: ProviderCustomBinding;
  credentialPatches?: ProviderCredentialPatches;
}

export interface ProviderBundleWriteDraft {
  requestFilterVersion?: 1;
  id: string;
  familyId: string;
  name: string;
  websiteUrl?: string;
  notes?: string;
  icon?: string;
  iconColor?: string;
  buddyLoginSite?: CodeBuddySite;
  modelPolicyScope: ProviderModelPolicyScope;
  modelPolicy?: ProviderModelPolicy;
  requestFilter?: RequestModelFilter;
  upstreamModel?: string;
  testApp: CoreProviderApp;
  testModel?: string;
  surfaceTestModels?: Partial<Record<CoreProviderApp, string>>;
  transport?: ProviderTransportOverrides;
  managedAccount?: {
    accountId: string;
    authIdentityGeneration: number;
  };
  awsRegion?: string;
  surfaces: ProviderBundleSurfaceWriteDraft[];
  credentialPatches?: ProviderCredentialPatches;
  expectedRevision?: number;
  clientRequestId?: string;
}

export interface ProviderBundleReferencePreview {
  bundleId: string;
  revision: number;
  shareIds: string[];
  blocked: boolean;
}

export interface ProviderBundleRebindPreview {
  previewToken: string;
  bundleId: string;
  sourceRevision: number;
  target: ProviderBundleView;
  changes: Array<{
    app: CoreProviderApp;
    before: ProviderCustomBinding;
    after: ProviderCustomBinding;
  }>;
  runtimes: Partial<
    Record<
      CoreProviderApp,
      {
        beforeFingerprint: string | null;
        afterFingerprint: string | null;
      }
    >
  >;
  shareIds: string[];
}

export type ProviderDraftProbe = "models" | "request";
export type ProviderCheckOutcome =
  | "success" | "unsupported" | "invalid_config" | "missing_credential" | "auth"
  | "rate_limit" | "quota" | "timeout" | "network" | "upstream" | "protocol";
export interface ProviderDraftCheckModel {
  id: string;
  upstreamModel: string;
  displayName?: string;
}
export interface ProviderDraftSurfaceCheck {
  failureReason?: "response" | "incomplete" | "auth" | "quota" | "rate_limit" | "upstream";
  profileId?: string;
  app: CoreProviderApp;
  outcome: ProviderCheckOutcome;
  /** False when nothing upstream answered, e.g. a directory built into the Client. */
  upstreamChecked: boolean;
  statusCode?: number;
  latencyMs: number;
  message?: string;
  model?: string;
  models: ProviderDraftCheckModel[];
}
export interface ProviderBundleDraftCheck {
  probe: ProviderDraftProbe;
  results: ProviderDraftSurfaceCheck[];
}

export interface ProviderBundleDraftValidation {
  bundleId: string;
  sourceRevision: number;
  requiresRebind: boolean;
  shareIds: string[];
  authentication: Partial<
    Record<
      CoreProviderApp,
      {
        location: "header" | "query";
        name: string;
        prefix: string;
      }
    >
  >;
}

export type ProviderCredentialPatch =
  | { action: "keep" }
  | { action: "replace"; value: string }
  | { action: "clear" };

export type ProviderCredentialPatches = Record<string, ProviderCredentialPatch>;

export type CodexProbeMode = "images" | "images-bridge" | "chat";
export interface CodexImageHistory {
  requestId: string;
  time: number;
  http: number;
  mode: CodexProbeMode;
  model?: string;
  imageModel?: string;
  status: string;
}
type ImageVerification = { state?: "supported" | "unsupported" | "unknown" | null; remainingMs?: number | null };
export interface CodexImageModels {
  verification?: Record<string, { http: ImageVerification; ws: ImageVerification }>;
  models: string[];
  preferred?: string | null;
}
export interface CodexImageTest {
  mode: CodexProbeMode;
  active: boolean;
  model: string;
  imageModel: string;
  evidence: "unknown" | "supported" | "unsupported";
  evidenceRemainingMs?: number | null;
  routerUrl?: string | null;
  ticketTtlMs?: number;
  requestedSize?: string;
  format?: string;
  specMismatch?: boolean;
  ticket?: string;
  ok?: boolean;
  requestId?: string;
  latencyMs?: number;
  preview?: string;
  width?: number;
  height?: number;
  status?: number;
  error?: string;
  param?: string;
}

export const providersApi = {
  codexImageHistory(providerId: string, expectedRevision?: number): Promise<{ history: CodexImageHistory[] }> {
    return invokeCommand("get_codex_image_models", { providerId, expectedRevision, historyOnly: true }, { cache: "no-store" });
  },
  codexImageModels(providerId: string, expectedRevision: number | undefined, forceRefresh: boolean, signal: AbortSignal): Promise<CodexImageModels> {
    return invokeCommand("get_codex_image_models", { providerId, expectedRevision, forceRefresh }, { cache: "no-store", signal });
  },
  testCodexImage(providerId: string, mode: CodexProbeMode, options: {
    expectedRevision?: number;
    imageModel?: string;
    chatModel?: string;
    ticket?: string;
  } = {}): Promise<CodexImageTest> {
    return invokeCommand("test_codex_image", { providerId, mode, ...options }, { cache: "no-store" });
  },
  async fetchOAuthModelMenu(scope: OAuthModelMenuScope, forceRefresh = false, signal?: AbortSignal): Promise<OAuthModelMenu> {
    const result = await invokeCommand<OAuthModelMenu>("fetch_oauth_model_menu",
      { scope, forceRefresh }, { cache: "no-store", signal });
    const echo = result.scope;
    if (echo.familyId !== scope.familyId || echo.accountId !== scope.accountId
      || echo.authIdentityGeneration !== scope.authIdentityGeneration
      || echo.saved.length !== scope.saved.length
      || echo.saved.some((saved, index) => {
        const sent = scope.saved[index];
        return saved.app !== sent.app || saved.providerId !== sent.providerId
          || saved.providerRevision !== sent.providerRevision || saved.runtimeFingerprint !== sent.runtimeFingerprint;
      })) {
      throw new Error("Model catalog binding changed");
    }
    return result;
  },
  async fetchSavedModels(scope: SavedModelScope, signal?: AbortSignal): Promise<SavedProviderModels> {
    const result = await invokeCommand<SavedProviderModels>("fetch_saved_provider_models",
      { ...scope }, { cache: "no-store", signal });
    if (result.scope.app !== scope.app || result.scope.providerId !== scope.providerId
      || result.scope.providerRevision !== scope.providerRevision
      || result.scope.runtimeFingerprint !== scope.runtimeFingerprint) {
      throw new Error("Model catalog binding changed");
    }
    return result;
  },
  async fetchZenModels(forceRefresh = false, signal?: AbortSignal): Promise<ZenModelCatalog> {
    return invokeCommand<ZenModelCatalog>("fetch_opencode_zen_models", { forceRefresh }, { cache: "no-store", signal });
  },
  async fetchDevinAccountModels(
    identity: { accountId: string; authIdentityGeneration: number },
    forceRefresh = false,
    signal?: AbortSignal,
  ): Promise<DevinAccountModels> {
    const catalog = await invokeCommand<DevinAccountModels>(
      "fetch_devin_account_models", { ...identity, forceRefresh }, { cache: "no-store", signal },
    );
    if (catalog.accountId !== identity.accountId || catalog.authIdentityGeneration !== identity.authIdentityGeneration) {
      throw new Error("Devin account changed during model discovery");
    }
    return catalog;
  },
  async fetchBuddyAccountModels(
    identity: { providerType: BuddyProviderType; accountId: string; authIdentityGeneration: number },
    forceRefresh = false,
    signal?: AbortSignal,
  ): Promise<BuddyAccountModels> {
    const catalog = await invokeCommand<BuddyAccountModels>(
      "fetch_buddy_account_models", { ...identity, forceRefresh }, { cache: "no-store", signal },
    );
    if (catalog.providerType !== identity.providerType || catalog.accountId !== identity.accountId
      || catalog.authIdentityGeneration !== identity.authIdentityGeneration) {
      throw new Error("Account identity changed during model discovery");
    }
    return catalog;
  },
  async testGrokMedia(
    providerId: string,
    operation: ProviderInferenceTestResponse["operation"],
  ): Promise<ProviderInferenceTestResponse> {
    return jsonFetch(
      `/api/providers/${encodeURIComponent(providerId)}/inference-test`,
      {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ operation }),
      },
    );
  },
  async getRequestDefaults(): Promise<ProviderRequestDefaults> {
    return await invokeCommand("get_provider_request_defaults");
  },

  async saveRequestDefaults(
    defaults: ProviderRequestDefaults,
  ): Promise<boolean> {
    return await invokeCommand("save_provider_request_defaults", { defaults });
  },

  async getHealthCheckConfig(): Promise<ProviderHealthCheckConfig> {
    return await invokeCommand("get_provider_health_check_config");
  },

  async saveHealthCheckConfig(
    config: ProviderHealthCheckConfig,
  ): Promise<boolean> {
    return await invokeCommand("save_provider_health_check_config", { config });
  },

  async getBundles(): Promise<ProviderBundleView[]> {
    return await invokeCommand("get_provider_bundles");
  },

  async getBundle(id: string): Promise<ProviderBundleView> {
    return await invokeCommand(
      "get_provider_bundle",
      { id },
      { cache: "no-store" },
    );
  },

  async previewBundleRebind(
    bundle: ProviderBundleWriteDraft,
  ): Promise<ProviderBundleRebindPreview> {
    const response = await invokeCommand<{
      preview: ProviderBundleRebindPreview;
    }>(
      "rebind_custom_provider_bundle",
      { mode: "preview", bundle },
      { cache: "no-store" },
    );
    return response.preview;
  },

  async validateBundleDraft(
    bundle: ProviderBundleWriteDraft,
    shareEnabled: boolean,
  ): Promise<ProviderBundleDraftValidation> {
    return await invokeCommand(
      "validate_provider_bundle_draft",
      { bundle, shareEnabled },
      { cache: "no-store" },
    );
  },

  /** Contacts the upstream with an unsaved draft. Nothing is stored. */
  async checkBundleDraft(
    bundle: ProviderBundleWriteDraft,
    options: { app?: CoreProviderApp; probe: ProviderDraftProbe; model?: string },
    signal?: AbortSignal,
  ): Promise<ProviderBundleDraftCheck> {
    return await invokeCommand(
      "check_provider_bundle_draft",
      { bundle, ...options },
      { cache: "no-store", signal },
    );
  },

  async applyBundleRebind(
    bundle: ProviderBundleWriteDraft,
    previewToken: string,
  ): Promise<ProviderBundleView> {
    const response = await invokeCommand<{ bundle: ProviderBundleView }>(
      "rebind_custom_provider_bundle",
      { mode: "apply", bundle, previewToken },
      { cache: "no-store" },
    );
    return response.bundle;
  },

  async updateBundleSortOrder(updates: ProviderSortUpdate[]): Promise<boolean> {
    return await invokeCommand("update_provider_bundles_sort_order", {
      updates,
    });
  },

  async upsertBundle(
    bundle: ProviderBundleWriteDraft | { id: string; expectedRevision: number; name: string },
  ): Promise<ProviderBundleView> {
    return await invokeCommand("upsert_provider_bundle", { bundle });
  },

  async getBundleDeletePreview(
    id: string,
  ): Promise<ProviderBundleReferencePreview> {
    return await invokeCommand("get_provider_bundle_delete_preview", { id });
  },

  async deleteBundle(id: string, expectedRevision: number, confirmedShare?: [string, number]): Promise<boolean> {
    return await invokeCommand("delete_provider_bundle", {
      confirmedShare,
      id,
      expectedRevision,
    });
  },

  async getAll(appId: CoreProviderApp): Promise<Record<string, Provider>> {
    return await invokeCommand("get_providers", { app: appId });
  },

  async getResources(appId: CoreProviderApp): Promise<ProviderResource[]> {
    return await invokeCommand("get_provider_resources", { app: appId });
  },

  async getCodingPlanQuota(
    app: CoreProviderApp,
    providerId: string,
  ): Promise<CodingPlanQuotaSnapshot> {
    return await invokeCommand("get_coding_plan_quota", { app, providerId });
  },

  async refreshCodingPlanQuota(
    app: CoreProviderApp,
    providerId: string,
  ): Promise<CodingPlanQuotaSnapshot> {
    return await invokeCommand(
      "refresh_coding_plan_quota",
      { app, providerId },
      { cache: "no-store" },
    );
  },

  async manageOllamaDevice(
    resource: ProviderResource,
    action: "status" | "start" | "confirm" | "revoke",
    observed?: OllamaDeviceStatus,
  ): Promise<OllamaDeviceStatus> {
    return await invokeCommand(
      "manage_ollama_device",
      {
        app: resource.app,
        providerId: resource.provider.id,
        action,
        providerRevision: observed?.providerRevision,
        credentialGeneration: observed?.credentialGeneration,
      },
      { cache: "no-store" },
    );
  },

  async getProviderAccountUsage(
    app: CoreProviderApp,
    providerId: string,
  ): Promise<OllamaCloudSnapshot> {
    return await invokeCommand("get_provider_account_usage", {
      app,
      providerId,
    });
  },

  async refreshProviderAccountUsage(
    app: CoreProviderApp,
    providerId: string,
  ): Promise<OllamaCloudSnapshot> {
    return await invokeCommand(
      "refresh_provider_account_usage",
      { app, providerId },
      { cache: "no-store" },
    );
  },

  async getCredential(
    appId: CoreProviderApp,
    providerId: string,
    slot: string,
  ): Promise<string> {
    return await invokeCommand(
      "get_provider_credential",
      {
        app: appId,
        providerId,
        slot,
      },
      { cache: "no-store" },
    );
  },
};
