import {
  readSharedConnection,
  startSharedConnection,
  type SharedConnectionDraft,
} from "./customConnection";
import { resolveBundleIcon } from "./bundleIcon";
import type {
  ProviderBundleSurfaceWriteDraft,
  ProviderBundleView,
  ProviderBundleWriteDraft,
  ProviderCredentialPatches,
  ProviderCustomBinding,
  ProviderModelPolicyScope,
  RequestModelFilter,
  ProviderResource,
  ProviderRuntimePlan,
} from "@/lib/api/providers";
import type { CodeBuddySite } from "@/lib/api/auth";
import {
  customPolicyForProfile,
  customAuthSchemesForProtocol,
  recommendedCustomAuth,
  driverForProfile,
  familyById,
  modelPoliciesForProfile,
  optionSchemaForDriver,
  profileById,
  providerRegistry,
  type CoreProviderApp,
  type ProviderFamilySpec,
  type ProviderModelPolicy,
  type ProviderRegistryProfile,
} from "@/server/providerRegistry";
import {
  createDraftForProfile,
  defaultSingleModel,
  profileAllowsEndpointEditing,
  readEndpoint,
  readModelPolicy,
  readUpstreamModel,
} from "@/server/providers/editor/providerDraft";

export const PRIMARY_SECRET_SLOT = "/settingsConfig/apiKey";
export const EXTRA_HEADER_PREFIX = "/settingsConfig/extraHeaders/";

const CUSTOM_AUTH_HEADER_DENYLIST = new Set([
  "proxy-authorization",
  "proxy-authenticate",
  "host",
  "content-length",
  "content-type",
  "connection",
  "keep-alive",
  "te",
  "trailer",
  "transfer-encoding",
  "upgrade",
  "user-agent",
]);

const EXTRA_HEADER_DENYLIST = new Set([
  ...CUSTOM_AUTH_HEADER_DENYLIST,
  "authorization",
  "x-api-key",
  "api-key",
  "x-goog-api-key",
]);

function escapePointerSegment(value: string): string {
  return value.replace(/~/g, "~0").replace(/\//g, "~1");
}

function unescapePointerSegment(value: string): string {
  return value.replace(/~1/g, "/").replace(/~0/g, "~");
}

function extraHeaderSlot(name: string): string {
  return `${EXTRA_HEADER_PREFIX}${escapePointerSegment(name)}`;
}

export const AWS_CREDENTIAL_SLOTS = {
  access_key_id: "/settingsConfig/env/AWS_ACCESS_KEY_ID",
  secret_access_key: "/settingsConfig/env/AWS_SECRET_ACCESS_KEY",
  session_token: "/settingsConfig/env/AWS_SESSION_TOKEN",
} as const;

export interface BundleSecretDraft {
  configured: boolean;
  value: string;
  clear: boolean;
}

export interface BundleHeaderDraft {
  id: string;
  name: string;
  originalName?: string;
  configured: boolean;
  value: string;
  removed: boolean;
}

// Keep uncommitted input in the draft so a direct save includes the last ID.
export interface DraftRequestModelFilter extends RequestModelFilter {
  input?: string;
  // Only an unmatched ID belongs in input. Search text stays local to the
  // editor even when this draft is copied to a different interface.
  search?: string;
  showEmptyError?: boolean;
}

export interface BundleSurfaceEditorDraft {
  app: CoreProviderApp;
  enabled: boolean;
  profileId: string;
  modelPolicy: ProviderModelPolicy;
  requestFilter?: DraftRequestModelFilter;
  filterDrafts?: Partial<Record<RequestModelFilter["mode"], DraftRequestModelFilter>>;
  showEmptyModelError?: boolean;
  upstreamModel: string;
  endpoint: string;
  driverOptions: {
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
  customBinding?: ProviderCustomBinding;
  // Editing intent only. Persisted bindings stay concrete and pinned on reload.
  authMode?: "recommended" | "preserve" | "manual";
  /** "auto" lets the editor pick the protocol until the user chooses one. */
  protocolMode?: "auto";
  /** Custom only: uses the address and Key filled in once for the Provider. */
  follows?: boolean;
  secret: BundleSecretDraft;
  headers: BundleHeaderDraft[];
  runtime?: ProviderRuntimePlan;
}

export interface ProviderBundleEditorDraft {
  id: string;
  familyId: string;
  name: string;
  websiteUrl: string;
  notes: string;
  icon?: string;
  iconColor?: string;
  buddyLoginSite?: CodeBuddySite;
  expectedRevision?: number;
  clientRequestId?: string;
  accountId: string;
  accountGeneration?: number;
  endpoint: string;
  awsRegion: string;
  modelPolicyScope: ProviderModelPolicyScope;
  modelPolicy: ProviderModelPolicy;
  requestFilter?: DraftRequestModelFilter;
  filterDrafts?: Partial<Record<RequestModelFilter["mode"], DraftRequestModelFilter>>;
  showEmptyModelError?: boolean;
  upstreamModel: string;
  testApp: CoreProviderApp;
  testModel: string;
  surfaceTestModels: Record<CoreProviderApp, string>;
  transport: {
    timeoutSeconds: string;
    streamFirstByteTimeoutSeconds: string;
    streamIdleTimeoutSeconds: string;
  };
  secrets: Record<string, BundleSecretDraft>;
  /** Custom only. Editing aid; every Surface still holds its own values. */
  shared?: SharedConnectionDraft;
  surfaces: BundleSurfaceEditorDraft[];
}

export function bundleProbeModel(
  draft: ProviderBundleEditorDraft,
  app: CoreProviderApp,
  globalDefault?: string,
): { fixedModel?: string; defaultModel?: string; inheritedModel?: string; effectiveModel?: string } {
  const surface = draft.surfaces.find((item) => item.app === app);
  const profile = surface && profileById(surface.profileId);
  const providerType = profile?.compatibilityProviderType;
  const buddy = providerType === "workbuddy_oauth" || providerType === "codebuddy_oauth";
  const explicitTestModel = providerType != null && [
    "trae_raw_chat", "trae_raw_chat_intl", "kiro_oauth", "amazon_q_oauth", "github_copilot", "opencode_zen",
  ].includes(providerType);
  const policy = surface && effectiveSurfacePolicy(draft, surface);
  const openai = providerType === "codex_oauth" || surface?.profileId === "codex.openai_api_key";
  const inheritsFactory = !globalDefault || globalDefault === (app === "codex" ? "gpt-5.6-luna@low" : "claude-haiku-4-5-20251001");
  const inheritedDefault = openai && inheritsFactory
    ? (app === "codex" ? "gpt-6.2-sol@low" : "gpt-6.2-sol") : globalDefault;
  const followsFixed = openai || profile?.credentialPolicy.mode === "managed_account" && providerType !== "devin_oauth"
    || providerType === "opencode_zen";
  const fixedModel = followsFixed && policy?.modelPolicy === "single"
    ? policy.upstreamModel.trim() || undefined : undefined;
  const defaultModel = profile?.defaultTestModel ?? (buddy ? "auto" : explicitTestModel ? undefined : inheritedDefault);
  const testOverride = app === draft.testApp ? draft.testModel.trim() : "";
  const inheritedModel = fixedModel || testOverride || defaultModel;
  return {
    fixedModel,
    defaultModel,
    inheritedModel,
    effectiveModel: fixedModel || draft.surfaceTestModels[app]?.trim() || inheritedModel,
  };
}

export function excludedProbeModel(draft: ProviderBundleEditorDraft, app: CoreProviderApp, globalDefault?: string): string | undefined {
  const surface = draft.surfaces.find((item) => item.app === app);
  if (!surface?.enabled) return;
  const policy = effectiveSurfacePolicy(draft,surface);
  const rule = policy.modelPolicy === "passthrough" && normalizeRequestFilter(policy.requestFilter);
  if (!rule) return;
  const model = bundleProbeModel(draft, app, globalDefault).effectiveModel;
  if (!model) return;
  const provider = profileById(surface.profileId)?.compatibilityProviderType ?? "";
  const exact = ["devin_oauth","qoder_cosy","trae_raw_chat","trae_raw_chat_intl"].includes(provider);
  const wire = app === "codex" && !exact ? model.replace(/[@#].+$/, "") : model;
  return rule.models.includes(wire) === (rule.mode === "allowlist") ? undefined : wire;
}

export function resolvePersistedClaudeControlTarget(
  bundle: ProviderBundleView | undefined,
  draft: Pick<ProviderBundleEditorDraft, "accountId" | "accountGeneration" | "expectedRevision" | "familyId" | "id">,
) {
  if (!bundle || bundle.id !== draft.id || bundle.familyId !== "family.claude_oauth" ||
      bundle.familyId !== draft.familyId || !draft.accountId || draft.accountGeneration == null ||
      draft.expectedRevision !== bundle.revision) return null;
  const surfaces = Object.values(bundle.surfaces).filter(Boolean);
  if (!surfaces.length || !surfaces.every(resource => {
    const binding = resource?.provider.meta?.authBinding;
    return binding?.authProvider === "claude_oauth" && binding.accountId === draft.accountId &&
      binding.authIdentityGeneration === draft.accountGeneration;
  })) return null;
  return { providerId: bundle.id, expectedRevision: bundle.revision,
    accountId: draft.accountId, authIdentityGeneration: draft.accountGeneration };
}

export function resolvePersistedCodexControlTarget(
  bundle: ProviderBundleView | undefined,
  draft: Pick<ProviderBundleEditorDraft, "accountId" | "expectedRevision">,
  duplicate: boolean,
): {
  providerId: string;
  expectedRevision: number;
  accountId: string;
} | null {
  if (
    !bundle ||
    duplicate ||
    !draft.accountId ||
    draft.expectedRevision !== bundle.revision
  ) {
    return null;
  }

  const boundAccountIds = new Set(
    Object.values(bundle.surfaces)
      .map((resource) => resource?.provider.meta?.authBinding)
      .flatMap((binding) =>
        binding?.authProvider === "codex_oauth" && binding.accountId
          ? [binding.accountId]
          : [],
      ),
  );
  if (boundAccountIds.size !== 1 || !boundAccountIds.has(draft.accountId)) {
    return null;
  }

  return {
    providerId: bundle.id,
    expectedRevision: bundle.revision,
    accountId: draft.accountId,
  };
}

function initialCustomBinding(
  profile: ProviderRegistryProfile,
): ProviderCustomBinding {
  const protocol = customPolicyForProfile(profile)?.defaultProtocol as
    | ProviderCustomBinding["upstreamProtocol"]
    | undefined;
  const authScheme = protocol && recommendedCustomAuth(profile, protocol);
  if (!protocol || !authScheme)
    throw new Error(`Missing Custom recommendation for ${profile.profileId}`);
  return { upstreamProtocol: protocol, authScheme };
}

export function updateCustomProtocol(
  surface: BundleSurfaceEditorDraft,
  protocol: ProviderCustomBinding["upstreamProtocol"],
): BundleSurfaceEditorDraft {
  const profile = profileById(surface.profileId);
  const authScheme =
    surface.authMode === "recommended" && profile
      ? recommendedCustomAuth(profile, protocol)
      : surface.customBinding?.authScheme;
  if (!authScheme) return surface;
  return {
    ...surface,
    customBinding: { upstreamProtocol: protocol, authScheme },
  };
}

export function useRecommendedCustomAuth(
  surface: BundleSurfaceEditorDraft,
): BundleSurfaceEditorDraft {
  return updateCustomProtocol(
    { ...surface, authMode: "recommended" },
    surface.customBinding!.upstreamProtocol,
  );
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

export const BUNDLE_TEST_APP_ORDER: CoreProviderApp[] = [
  "codex",
  "claude",
  "gemini",
];

export function automaticBundleProbeApp(
  surfaces: BundleSurfaceEditorDraft[],
): CoreProviderApp | undefined {
  return BUNDLE_TEST_APP_ORDER.find((app) =>
    surfaces.some((surface) => {
      if (surface.app !== app || !surface.enabled) return false;
      const profile = profileById(surface.profileId);
      if (!profile) return false;
      const fixed = driverForProfile(profile);
      if (fixed) return fixed.operations.test === "supported";
      const policy = customPolicyForProfile(profile);
      const binding = surface.customBinding;
      return !!binding && !!policy && providerRegistry.drivers.some((driver) =>
        policy.allowedDriverIds.includes(driver.driverId) &&
        driver.upstreamProtocol === binding.upstreamProtocol &&
        driver.acceptedAuthSchemes.includes(binding.authScheme) &&
        driver.operations.test === "supported");
    }),
  );
}

export function defaultBundleTestApp(
  _family: ProviderFamilySpec,
  surfaces: BundleSurfaceEditorDraft[],
): CoreProviderApp {
  const enabledApps = new Set(
    surfaces.filter((surface) => surface.enabled).map((surface) => surface.app),
  );
  return (
    automaticBundleProbeApp(surfaces) ??
    BUNDLE_TEST_APP_ORDER.find((app) => enabledApps.has(app)) ??
    BUNDLE_TEST_APP_ORDER.find((app) =>
      surfaces.some((surface) => surface.app === app),
    ) ??
    "claude"
  );
}

export function normalizeBundleTestApp(
  draft: ProviderBundleEditorDraft,
): ProviderBundleEditorDraft {
  const family = familyById(draft.familyId);
  if (!family) return draft;
  const testApp = defaultBundleTestApp(family, draft.surfaces);
  return testApp === draft.testApp ? draft : { ...draft, testApp, testModel: "" };
}

function sourceSurface(
  family: ProviderFamilySpec,
  surfaces: BundleSurfaceEditorDraft[],
): BundleSurfaceEditorDraft {
  const sourceProfile = profileById(family.credentialProfileId);
  const source = surfaces.find((surface) => surface.app === sourceProfile?.app);
  if (!source)
    throw new Error(`Family ${family.familyId} has no credential Surface`);
  return source;
}

export function providerBundleWebsiteEditable(
  family: ProviderFamilySpec,
): boolean {
  return profileById(family.credentialProfileId)?.formComposition === "custom";
}

function bundleWebsite(family: ProviderFamilySpec, websiteUrl?: string): string {
  if (providerBundleWebsiteEditable(family)) return websiteUrl ?? "";
  const profile = profileById(family.credentialProfileId);
  if (!profile)
    throw new Error(`Unknown profile ${family.credentialProfileId}`);
  return createDraftForProfile(profile).websiteUrl;
}

function modelControlProfilesForFamily(
  family: ProviderFamilySpec,
): ProviderRegistryProfile[] {
  const profiles = family.surfaces.map((surface) =>
    profileById(surface.profileId),
  );
  if (profiles.some((profile) => !profile)) return [];
  const resolved = profiles as ProviderRegistryProfile[];
  const configurable = resolved.filter(
    (profile) => modelPoliciesForProfile(profile).length > 1,
  );
  return configurable.length > 0 ? configurable : resolved;
}

function profileHasConfigurableModelPolicy(
  profile: ProviderRegistryProfile,
): boolean {
  return modelPoliciesForProfile(profile).length > 1;
}

export function configurableModelSurfaceCount(
  family: ProviderFamilySpec,
): number {
  return family.surfaces.filter((surface) => {
    const profile = profileById(surface.profileId);
    return profile ? profileHasConfigurableModelPolicy(profile) : false;
  }).length;
}

function modelPolicyCapabilitySignature(
  profile: ProviderRegistryProfile,
): string {
  return [...modelPoliciesForProfile(profile)].sort().join("|");
}

export function requiresPerAppModelPolicy(family: ProviderFamilySpec): boolean {
  const profiles = family.surfaces.map((surface) =>
    profileById(surface.profileId),
  );
  if (profiles.length < 2 || profiles.some((profile) => !profile)) return false;
  const resolved = profiles as ProviderRegistryProfile[];
  const firstSignature = modelPolicyCapabilitySignature(resolved[0]!);
  return resolved
    .slice(1)
    .some(
      (profile) => modelPolicyCapabilitySignature(profile) !== firstSignature,
    );
}

function defaultsToPerAppModelPolicy(family: ProviderFamilySpec, surfaces: BundleSurfaceEditorDraft[]): boolean {
  if (requiresPerAppModelPolicy(family)) return true;
  const profiles = family.surfaces
    .map((surface) => profileById(surface.profileId))
    .filter((profile): profile is ProviderRegistryProfile => Boolean(profile));
  if (profiles.length < 2) return false;
  const defaultModels = new Set(
    profiles.map((profile) => profile.defaultUpstreamModel ?? ""),
  );
  const defaultPolicies = new Set(surfaces.map((surface) => surface.modelPolicy));
  return defaultModels.size > 1 || defaultPolicies.size > 1;
}

export function supportsPerAppModelPolicy(family: ProviderFamilySpec): boolean {
  return (
    requiresPerAppModelPolicy(family) ||
    family.surfaces.filter(({ profileId }) => {
      const profile = profileById(profileId);
      return profile && modelPoliciesForProfile(profile).includes("passthrough");
    }).length >= 2
  );
}

function modelControlSurface(
  family: ProviderFamilySpec,
  surfaces: BundleSurfaceEditorDraft[],
): BundleSurfaceEditorDraft {
  const profile = modelControlProfilesForFamily(family)[0];
  const surface = surfaces.find(
    (candidate) => candidate.profileId === profile?.profileId,
  );
  if (!surface)
    throw new Error(`Family ${family.familyId} has no model control Surface`);
  return surface;
}

export function modelPoliciesForFamily(
  family: ProviderFamilySpec,
): ProviderModelPolicy[] {
  const profiles = modelControlProfilesForFamily(family);
  const first = profiles[0];
  if (!first) return [];
  return modelPoliciesForProfile(first).filter((policy) =>
    profiles.every((profile) =>
      modelPoliciesForProfile(profile).includes(policy),
    ),
  );
}

export function defaultUpstreamModelForFamily(
  family: ProviderFamilySpec,
): string {
  return (
    modelControlProfilesForFamily(family)
      .map(defaultSingleModel)
      .find(Boolean) ?? ""
  );
}

function initialBundleModel(
  family: ProviderFamilySpec,
  surfaces: BundleSurfaceEditorDraft[],
): { policy: ProviderModelPolicy; upstreamModel: string; requestFilter?: RequestModelFilter } {
  const source = modelControlSurface(family, surfaces);
  const allowedPolicies = modelPoliciesForFamily(family);
  return {
    policy: allowedPolicies.includes(source.modelPolicy)
      ? source.modelPolicy
      : (allowedPolicies[0] ?? source.modelPolicy),
    upstreamModel: source.upstreamModel,
    requestFilter: source.requestFilter,
  };
}

function credentialSlotsForFamily(
  family: ProviderFamilySpec,
): Array<{ logical: string; pointer: string }> {
  const profile = profileById(family.credentialProfileId);
  if (!profile) return [];
  if (profile.credentialPolicy.mode === "static_secret") {
    if (profile.credentialPolicy.authScheme === "ollama_signature") return [];
    return profile.credentialPolicy.slots.map((slot) => ({
      logical: slot,
      pointer: slot.startsWith("/") ? slot : PRIMARY_SECRET_SLOT,
    }));
  }
  if (profile.credentialPolicy.mode === "aws") {
    return profile.credentialPolicy.slots.map((logical) => ({
      logical,
      pointer:
        AWS_CREDENTIAL_SLOTS[logical as keyof typeof AWS_CREDENTIAL_SLOTS] ??
        PRIMARY_SECRET_SLOT,
    }));
  }
  return [];
}

/** Slots that only read plan usage. Requests never need them, so they are optional. */
export function usageCredentialSlots(family: ProviderFamilySpec): string[] {
  return (profileById(family.credentialProfileId)?.codingPlan?.quota.credentialSlots ?? [])
    .filter(({ role }) => role !== "inference_credential")
    .map(({ slot }) => slot);
}

function configuredSlot(
  slots: string[],
  canonical: string,
): string | undefined {
  const suffix = canonical.slice(canonical.lastIndexOf("/"));
  return slots.find((slot) => slot === canonical || slot.endsWith(suffix));
}

function storedRequestFilter(mapping: unknown): RequestModelFilter | undefined {
  if (!mapping || typeof mapping !== "object" || !("requestFilter" in mapping)) return;
  const filter = mapping.requestFilter;
  if (!filter || typeof filter !== "object" || !("mode" in filter) || !("models" in filter)) return;
  const { mode, models } = filter;
  if ((mode === "allowlist" || mode === "denylist") && Array.isArray(models) &&
      models.every((id): id is string => typeof id === "string")) {
    return normalizeRequestFilter({ mode, models });
  }
}

function surfaceFromResource(
  family: ProviderFamilySpec,
  app: CoreProviderApp,
  profileId: string,
  enabled: boolean,
  resource?: ProviderResource,
): BundleSurfaceEditorDraft {
  const profile = profileById(profileId);
  if (!profile) throw new Error(`Unknown profile ${profileId}`);
  const preset = createDraftForProfile(profile);
  const runtime = resource?.runtime;
  const settings = clone(
    (resource?.provider.settingsConfig ?? preset.settingsConfig) as Record<
      string,
      unknown
    >,
  );
  const configuredHeaderSlots = (resource?.credentialSlots ?? []).filter(
    (slot) => slot.startsWith(EXTRA_HEADER_PREFIX),
  );
  const runtimeHeaders = new Map(
    (runtime?.extraHeaders ?? []).map((header) => [
      header.credentialSlot,
      header.name,
    ]),
  );
  const headers = configuredHeaderSlots.map((slot) => {
    const originalName = unescapePointerSegment(
      slot.slice(EXTRA_HEADER_PREFIX.length),
    );
    return {
      id: crypto.randomUUID(),
      name: originalName || runtimeHeaders.get(slot) || "",
      originalName,
      configured: true,
      value: "",
      removed: false,
    };
  });
  const runtimeOptions = runtime?.driverOptions ?? {};
  const configuredMeta = resource?.provider.meta ?? preset.meta ?? {};
  // Materialize defaults for new surfaces only. Adding an option to an
  // existing provider on an unrelated save would change its grant fingerprint.
  const codexDefaultOn = !resource && driverForProfile(profile)?.driverId === "oauth.openai_codex"
    ? true : undefined;
  const endpoint = runtime?.endpoint ?? readEndpoint(settings, app);
  const modelPolicy =
    runtime?.modelPolicy.mode ?? readModelPolicy(settings, profile);
  const requestFilter = runtime
    ? (runtime.modelPolicy.mode === "passthrough" ? normalizeRequestFilter(runtime.modelPolicy.requestFilter) : undefined)
    : (modelPolicy === "passthrough" ? storedRequestFilter(settings.modelMapping) : undefined);
  const upstreamModel =
    runtime?.modelPolicy.mode === "single"
      ? runtime.modelPolicy.upstreamModel
      : modelPolicy === "passthrough" && (profile.compatibilityProviderType === "devin_oauth" || profile.profileId === "codex.openrouter")
        ? defaultSingleModel(profile)
        : family.familyId === "family.custom_http" && modelPolicy === "passthrough"
          ? "" // Never offer the Registry's dated model as a choice.
          : readUpstreamModel(settings) ?? profile.defaultUpstreamModel ?? "";
  return {
    app,
    enabled,
    profileId,
    modelPolicy,
    requestFilter,
    upstreamModel,
    endpoint,
    driverOptions: {
      apiKeyField:
        stringOption(runtimeOptions.apiKeyField) ?? configuredMeta.apiKeyField,
      customUserAgent:
        stringOption(runtimeOptions.customUserAgent) ??
        configuredMeta.customUserAgent,
      codexServiceTier: (["standard", "priority", "ultrafast", "passthrough"] as const).find(
        (tier) => tier === (runtimeOptions.codexServiceTier ?? configuredMeta.codexServiceTier),
      ),
      codexFastMode:
        booleanOption(runtimeOptions.codexFastMode) ??
        configuredMeta.codexFastMode,
      codexImageGenerationEnabled:
        booleanOption(runtimeOptions.codexImageGenerationEnabled) ??
        configuredMeta.codexImageGenerationEnabled ??
        codexDefaultOn,
      codexImagesApiEnabled: booleanOption(runtimeOptions.codexImagesApiEnabled) ?? configuredMeta.codexImagesApiEnabled,
      codexChatImageMode: (["disabled", "explicit", "auto"] as const).find(
        (mode) => mode === (runtimeOptions.codexChatImageMode ?? configuredMeta.codexChatImageMode),
      ),
      codexChatImageAutoInject:
        booleanOption(runtimeOptions.codexChatImageAutoInject) ??
        configuredMeta.codexChatImageAutoInject,
      codexImageResponsesModel:
        stringOption(runtimeOptions.codexImageResponsesModel) ?? configuredMeta.codexImageResponsesModel,
      codexImageTransport: (["responses", "images"] as const).find(
        (mode) => mode === (runtimeOptions.codexImageTransport ?? configuredMeta.codexImageTransport),
      ),
      grokImageGenerationEnabled:
        booleanOption(runtimeOptions.grokImageGenerationEnabled) ??
        configuredMeta.grokImageGenerationEnabled ??
        false,
      grokImageEditEnabled:
        booleanOption(runtimeOptions.grokImageEditEnabled) ??
        configuredMeta.grokImageEditEnabled ??
        false,
      grokVideoGenerationEnabled:
        booleanOption(runtimeOptions.grokVideoGenerationEnabled) ??
        configuredMeta.grokVideoGenerationEnabled ??
        false,
      codexWebsocketEnabled:
        booleanOption(runtimeOptions.codexWebsocketEnabled) ??
        configuredMeta.codexWebsocketEnabled ??
        codexDefaultOn,
      // Absent means off. Never materialize it here (see codexDefaultOn).
      codexUpstreamWebsocketEnabled:
        booleanOption(runtimeOptions.codexUpstreamWebsocketEnabled) ??
        configuredMeta.codexUpstreamWebsocketEnabled,
      codexResponsesKeepaliveIntervalMs:
        numberOption(runtimeOptions.codexResponsesKeepaliveIntervalMs) ??
        configuredMeta.codexResponsesKeepaliveIntervalMs,
      traeToolSimulationEnabled:
        booleanOption(runtimeOptions.traeToolSimulationEnabled) ??
        configuredMeta.traeToolSimulationEnabled ??
        false,
      codexRoutingHintEnabled:
        booleanOption(runtimeOptions.codexRoutingHintEnabled) ??
        configuredMeta.codexRoutingHintEnabled,
    },
    customBinding:
      (resource?.customBinding ? { ...resource.customBinding } : undefined) ??
      (profile.formComposition === "custom"
        ? initialCustomBinding(profile)
        : undefined),
    authMode: resource?.customBinding ? "preserve" : "recommended",
    secret: {
      configured: Boolean(
        resource?.credentialSlots.some(
          (slot) => !slot.startsWith(EXTRA_HEADER_PREFIX),
        ),
      ),
      value: "",
      clear: false,
    },
    headers,
    runtime,
  };
}

function stringOption(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function booleanOption(value: unknown): boolean | undefined {
  return typeof value === "boolean" ? value : undefined;
}

function numberOption(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value)
    ? value
    : undefined;
}

// New drafts only. Values are explicit probe models, or "" to inherit the server default.
export const passthroughProbes: Record<string, Partial<Record<CoreProviderApp, string>>> = {
  "family.custom_http": { claude: "", codex: "", gemini: "" },
  "family.github_copilot": { claude: "claude-haiku-4.5", codex: "gpt-5-mini" },
  "family.kiro_oauth": { claude: "claude-haiku-4.5" },
  "family.openrouter": { claude: "anthropic/claude-haiku-4.5", codex: "openai/gpt-5.6-luna" },
};

function availableName(base: string, existing: readonly string[]) {
  const names = new Set(existing.map(name => name.trim()));
  if (!names.has(base)) return base;
  for (let n = 2; ; n++) {
    const suffix = " " + n;
    const candidate = base.slice(0, 60 - suffix.length).replace(/[\uD800-\uDBFF]$/, "").trimEnd() + suffix;
    if (!names.has(candidate)) return candidate;
  }
}

export function createProviderBundleDraft(
  family: ProviderFamilySpec,
  existingNames: readonly string[] = [],
): ProviderBundleEditorDraft {
  const id = crypto.randomUUID();
  const surfaces = family.surfaces.map((surface) =>
    surfaceFromResource(
      family,
      surface.app,
      surface.profileId,
      surface.defaultEnabled,
    ),
  );
  // The Registry's fixed defaults still apply when reading legacy records.
  const custom = family.familyId === "family.custom_http";
  const probes = passthroughProbes[family.familyId];
  for (const surface of surfaces) {
    if (probes?.[surface.app] === undefined) continue;
    surface.modelPolicy = "passthrough";
    if (custom) surface.upstreamModel = "";
    surface.requestFilter = undefined;
  }
  const source = sourceSurface(family, surfaces);
  const sourceProfile = profileById(source.profileId)!;
  const sourcePreset = createDraftForProfile(sourceProfile);
  const model = initialBundleModel(family, surfaces);
  const testApp = defaultBundleTestApp(family, surfaces);
  const testProfile = surfaces.find((surface) => surface.app === testApp)?.profileId;
  const secrets = Object.fromEntries(
    credentialSlotsForFamily(family).map(({ pointer }) => [
      pointer,
      { configured: false, value: "", clear: false },
    ]),
  );
  const draft: ProviderBundleEditorDraft = {
    id,
    familyId: family.familyId,
    name: availableName(family.label, existingNames),
    websiteUrl: sourcePreset.websiteUrl,
    notes: "",
    icon: sourcePreset.icon,
    iconColor: sourcePreset.iconColor,
    clientRequestId: crypto.randomUUID(),
    accountId: "",
    endpoint: source.endpoint,
    awsRegion: readAwsRegion(
      sourcePreset.settingsConfig as Record<string, unknown>,
    ),
    modelPolicyScope: !custom && defaultsToPerAppModelPolicy(family, surfaces)
      ? "per_app"
      : "global",
    modelPolicy: model.policy,
    requestFilter: model.requestFilter,
    upstreamModel: model.upstreamModel,
    testApp,
    testModel: (testProfile && profileById(testProfile)?.defaultTestModel) || "",
    surfaceTestModels: { claude: "", codex: "", gemini: "", ...probes },
    transport: {
      timeoutSeconds: "",
      streamFirstByteTimeoutSeconds: "",
      streamIdleTimeoutSeconds: "",
    },
    secrets,
    surfaces,
  };
  return family.endpointScope === "surface" ? startSharedConnection(draft) : draft;
}

export function editProviderBundleDraft(
  bundle: ProviderBundleView,
): ProviderBundleEditorDraft {
  const family = familyById(bundle.familyId);
  if (!family) throw new Error(`Unknown family ${bundle.familyId}`);
  const surfaces = family.surfaces.map((surface) =>
    surfaceFromResource(
      family,
      surface.app,
      surface.profileId,
      bundle.enabledApps.includes(surface.app),
      bundle.surfaces[surface.app],
    ),
  );
  const source = sourceSurface(family, surfaces);
  const sourceResource = bundle.surfaces[source.app];
  const binding = sourceResource?.provider.meta?.authBinding;
  const model = initialBundleModel(family, surfaces);
  const secrets = Object.fromEntries(
    credentialSlotsForFamily(family).map(({ pointer }) => {
      const actual = configuredSlot(bundle.credentialSlots, pointer) ?? pointer;
      return [
        actual,
        {
          configured: bundle.credentialSlots.includes(actual),
          value: "",
          clear: false,
        },
      ];
    }),
  );
  const draft: ProviderBundleEditorDraft = {
    id: bundle.id,
    familyId: bundle.familyId,
    name: bundle.name,
    websiteUrl: bundleWebsite(family, bundle.websiteUrl),
    notes: bundle.notes ?? "",
    icon: resolveBundleIcon(bundle.familyId, bundle.icon),
    iconColor: bundle.iconColor,
    buddyLoginSite: bundle.buddyLoginSite,
    expectedRevision: bundle.revision,
    accountId: binding?.accountId ?? "",
    accountGeneration: binding?.authIdentityGeneration,
    endpoint: source.endpoint,
    awsRegion:
      sourceResource?.runtime?.awsRegion ??
      readAwsRegion(
        clone(
          (sourceResource?.provider.settingsConfig ?? {}) as Record<
            string,
            unknown
          >,
        ),
      ),
    modelPolicyScope: requiresPerAppModelPolicy(family)
      ? "per_app"
      : bundle.modelPolicyScope,
    modelPolicy: model.policy,
    requestFilter: model.requestFilter,
    upstreamModel: model.upstreamModel,
    testApp: defaultBundleTestApp(family, surfaces),
    testModel: bundle.testApp === defaultBundleTestApp(family, surfaces) ? bundle.testModel ?? "" : "",
    surfaceTestModels: {
      claude: bundle.surfaceTestModels.claude ?? "",
      codex: bundle.surfaceTestModels.codex ?? "",
      gemini: bundle.surfaceTestModels.gemini ?? "",
    },
    transport: {
      timeoutSeconds:
        bundle.transport.timeoutMs == null
          ? ""
          : String(bundle.transport.timeoutMs / 1_000),
      streamFirstByteTimeoutSeconds:
        bundle.transport.streamFirstByteTimeoutMs == null
          ? ""
          : String(bundle.transport.streamFirstByteTimeoutMs / 1_000),
      streamIdleTimeoutSeconds:
        bundle.transport.streamIdleTimeoutMs == null
          ? ""
          : String(bundle.transport.streamIdleTimeoutMs / 1_000),
    },
    secrets,
    surfaces,
  };
  return family.endpointScope === "surface" ? readSharedConnection(draft) : draft;
}

export function duplicateProviderBundleDraft(
  bundle: ProviderBundleView,
  existingNames: readonly string[] = [],
): ProviderBundleEditorDraft {
  const source = editProviderBundleDraft(bundle);
  const id = crypto.randomUUID();
  return {
    ...source,
    id,
    name: availableName(source.name.trim(), [...existingNames, source.name]),
    expectedRevision: undefined,
    clientRequestId: crypto.randomUUID(),
    shared: source.shared && {
      ...source.shared,
      secret: { configured: false, value: "", clear: false },
    },
    secrets: Object.fromEntries(
      Object.entries(source.secrets).map(([slot, secret]) => [
        slot,
        { ...secret, configured: false, value: "", clear: false },
      ]),
    ),
    surfaces: source.surfaces.map((surface) => ({
      ...surface,
      runtime: undefined,
      secret: {
        ...surface.secret,
        configured: false,
        value: "",
        clear: false,
      },
      headers: surface.headers.map((header) => ({
        ...header,
        configured: false,
        value: "",
      })),
    })),
  };
}

export function surfaceModelState(surface: BundleSurfaceEditorDraft): {
  policy: ProviderModelPolicy;
  upstreamModel: string;
} {
  return {
    policy: surface.modelPolicy,
    upstreamModel: surface.upstreamModel,
  };
}

export function modelPoliciesForSurface(
  surface: BundleSurfaceEditorDraft,
): ProviderModelPolicy[] {
  const profile = profileById(surface.profileId);
  return profile ? modelPoliciesForProfile(profile) : [];
}

// Some profiles permit only passthrough. They inherit a shared filter,
// while a fixed-only profile always keeps its own upstream model.
export function effectiveSurfacePolicy(draft: ProviderBundleEditorDraft, surface: BundleSurfaceEditorDraft) {
  if (draft.modelPolicyScope !== "global") return surface;
  const allowed = modelPoliciesForSurface(surface);
  if (!allowed.includes("passthrough")) return surface;
  return allowed.length > 1 ? draft : { ...surface, requestFilter: draft.requestFilter };
}

export function updateSurfaceModel(
  surface: BundleSurfaceEditorDraft,
  policy: ProviderModelPolicy,
  upstreamModel: string,
): BundleSurfaceEditorDraft {
  return { ...surface, modelPolicy: policy, upstreamModel, showEmptyModelError: undefined };
}

export function normalizeRequestFilter(filter?: DraftRequestModelFilter): RequestModelFilter | undefined {
  if (!filter) return undefined;
  const ids = filter.input?.trim() ? [...filter.models, filter.input] : filter.models;
  if (!ids.length) return undefined;
  return { mode: filter.mode, models: [...new Set(ids.map((id) => id.trim()))].sort() };
}

export function validRequestModelId(id: string): boolean {
  return Boolean(id.trim()) && new TextEncoder().encode(id.trim()).length <= 256 &&
    !Array.from(id.trim()).some((char) => char === "*" || char.charCodeAt(0) < 32 ||
      (char.charCodeAt(0) >= 127 && char.charCodeAt(0) <= 159));
}

export function changeModelPolicyScope(
  draft: ProviderBundleEditorDraft,
  scope: ProviderModelPolicyScope,
  sourceApp?: CoreProviderApp,
): ProviderBundleEditorDraft {
  const family = familyById(draft.familyId);
  const nextScope =
    family && requiresPerAppModelPolicy(family) ? "per_app" : scope;
  if (nextScope === draft.modelPolicyScope) return draft;
  if (nextScope === "global") {
    const source = draft.surfaces.find((surface) => surface.app === sourceApp) ?? draft.surfaces[0];
    return { ...draft, modelPolicyScope: nextScope, modelPolicy: source.modelPolicy,
      upstreamModel: source.upstreamModel, showEmptyModelError: source.showEmptyModelError,
      requestFilter: source.requestFilter, filterDrafts: source.filterDrafts };
  }
  return {
    ...draft,
    modelPolicyScope: nextScope,
    surfaces: draft.surfaces.map((surface) => {
      const profile = profileById(surface.profileId);
      if (!profile) return surface;
      const allowed = modelPoliciesForProfile(profile);
      const policy = allowed.includes(draft.modelPolicy)
        ? draft.modelPolicy
        : (allowed[0] ?? surface.modelPolicy);
      return {
        ...surface,
        filterDrafts: draft.filterDrafts,
        requestFilter: policy === "passthrough" ? draft.requestFilter : undefined,
        modelPolicy: policy,
        showEmptyModelError: draft.showEmptyModelError,
        upstreamModel: policy === "single"
          ? draft.upstreamModel.trim() ||
              (draft.familyId === "family.custom_http" ? "" : surface.upstreamModel || defaultSingleModel(profile))
          : surface.upstreamModel,
      };
    }),
  };
}

export function modelPolicySignature(policy: Pick<ProviderBundleEditorDraft, "modelPolicy" | "upstreamModel" | "requestFilter">) {
  return JSON.stringify(policy.modelPolicy === "single"
    ? ["single", policy.upstreamModel.trim()]
    : ["passthrough", normalizeRequestFilter(policy.requestFilter) ?? policy.requestFilter?.mode]);
}

export function perAppModelPoliciesDiffer(draft: ProviderBundleEditorDraft): boolean {
  return new Set(draft.surfaces.map(modelPolicySignature)).size > 1;
}

export function bundleModelPolicySignature(draft: ProviderBundleEditorDraft): string {
  return JSON.stringify([draft.modelPolicyScope, draft.modelPolicyScope === "global"
    ? modelPolicySignature(draft)
    : draft.surfaces.map((surface) => [surface.app, modelPolicySignature(surface)])]);
}

export function updateBundleModel(
  draft: ProviderBundleEditorDraft,
  policy: ProviderModelPolicy,
  upstreamModel: string,
): ProviderBundleEditorDraft {
  return {
    ...draft,
    modelPolicy: policy,
    upstreamModel,
  };
}

export function surfaceEndpoint(surface: BundleSurfaceEditorDraft): string {
  return surface.endpoint;
}

export function updateSurfaceEndpoint(
  surface: BundleSurfaceEditorDraft,
  endpoint: string,
): BundleSurfaceEditorDraft {
  return { ...surface, endpoint };
}

function readAwsRegion(settings: Record<string, unknown>): string {
  const env = settings.env;
  if (!env || typeof env !== "object" || Array.isArray(env)) return "us-east-1";
  const value = (env as Record<string, unknown>).AWS_REGION;
  return typeof value === "string" && value.trim() ? value.trim() : "us-east-1";
}

function secretPatches(
  secrets: Record<string, BundleSecretDraft>,
): ProviderCredentialPatches {
  const patches: ProviderCredentialPatches = {};
  for (const [slot, secret] of Object.entries(secrets)) {
    if (secret.clear) patches[slot] = { action: "clear" };
    else if (secret.value.trim()) {
      patches[slot] = { action: "replace", value: secret.value.trim() };
    } else if (secret.configured) patches[slot] = { action: "keep" };
  }
  return patches;
}

function customCredentialPatches(
  surface: BundleSurfaceEditorDraft,
): ProviderCredentialPatches {
  const patches = secretPatches({ [PRIMARY_SECRET_SLOT]: surface.secret });
  for (const header of surface.headers) {
    const originalSlot = header.originalName
      ? extraHeaderSlot(header.originalName)
      : undefined;
    const slot = extraHeaderSlot(header.name.trim());
    if (originalSlot && (header.removed || originalSlot !== slot)) {
      patches[originalSlot] = { action: "clear" };
    }
  }
  for (const header of surface.headers) {
    if (header.removed) continue;
    const originalSlot = header.originalName
      ? extraHeaderSlot(header.originalName)
      : undefined;
    const slot = extraHeaderSlot(header.name.trim());
    const renamed = Boolean(originalSlot && originalSlot !== slot);
    if (header.value.trim()) {
      patches[slot] = { action: "replace", value: header.value.trim() };
    } else if (header.configured && !renamed) {
      patches[slot] = { action: "keep" };
    }
  }
  return patches;
}

function driverForSurface(profileId: string, binding?: ProviderCustomBinding) {
  const profile = profileById(profileId);
  if (!profile) return undefined;
  const fixed = driverForProfile(profile);
  if (fixed) return fixed;
  if (!binding) return undefined;
  const policy = customPolicyForProfile(profile);
  return providerRegistry.drivers.find(
    (driver) =>
      policy?.allowedDriverIds.includes(driver.driverId) &&
      driver.upstreamProtocol === binding.upstreamProtocol &&
      driver.acceptedAuthSchemes.includes(binding.authScheme),
  );
}

function optionalSecondsAsMilliseconds(value: string): number | undefined {
  const trimmed = value.trim();
  return trimmed ? Number(trimmed) * 1_000 : undefined;
}

function typedDriverOptions(surface: BundleSurfaceEditorDraft) {
  const profile = profileById(surface.profileId);
  const driver = driverForSurface(surface.profileId, surface.customBinding);
  const schema = driver ? optionSchemaForDriver(driver) : undefined;
  const fields = new Set(schema?.fields ?? []);
  const apiKeyField = surface.driverOptions.apiKeyField?.trim();
  const customUserAgent = surface.driverOptions.customUserAgent?.trim();
  return {
    apiKeyField:
      profile?.formComposition === "custom" &&
      fields.has("apiKeyField") &&
      apiKeyField
        ? apiKeyField
        : undefined,
    customUserAgent:
      profile?.formComposition === "custom" &&
      fields.has("customUserAgent") &&
      customUserAgent
        ? customUserAgent
        : undefined,
    codexServiceTier: fields.has("codexServiceTier")
      ? surface.driverOptions.codexServiceTier
      : undefined,
    codexFastMode: fields.has("codexFastMode")
      ? surface.driverOptions.codexFastMode
      : undefined,
    codexImageGenerationEnabled: fields.has("codexImageGenerationEnabled")
      ? surface.driverOptions.codexImageGenerationEnabled
      : undefined,
    codexImagesApiEnabled: fields.has("codexImagesApiEnabled") ? surface.driverOptions.codexImagesApiEnabled : undefined,
    codexChatImageMode: fields.has("codexChatImageMode") ? surface.driverOptions.codexChatImageMode : undefined,
    codexChatImageAutoInject: fields.has("codexChatImageAutoInject")
      ? surface.driverOptions.codexChatImageAutoInject
      : undefined,
    codexImageResponsesModel: fields.has("codexImageResponsesModel")
      ? surface.driverOptions.codexImageResponsesModel?.trim() || undefined
      : undefined,
    codexImageTransport: fields.has("codexImageTransport")
      ? surface.driverOptions.codexImageTransport
      : undefined,
    grokImageGenerationEnabled: fields.has("grokImageGenerationEnabled")
      ? surface.driverOptions.grokImageGenerationEnabled
      : undefined,
    grokImageEditEnabled: fields.has("grokImageEditEnabled")
      ? surface.driverOptions.grokImageEditEnabled
      : undefined,
    grokVideoGenerationEnabled: fields.has("grokVideoGenerationEnabled")
      ? surface.driverOptions.grokVideoGenerationEnabled
      : undefined,
    codexWebsocketEnabled: fields.has("codexWebsocketEnabled")
      ? surface.driverOptions.codexWebsocketEnabled
      : undefined,
    codexUpstreamWebsocketEnabled: fields.has("codexUpstreamWebsocketEnabled")
      ? surface.driverOptions.codexUpstreamWebsocketEnabled
      : undefined,
    codexResponsesKeepaliveIntervalMs: fields.has(
      "codexResponsesKeepaliveIntervalMs",
    )
      ? surface.driverOptions.codexResponsesKeepaliveIntervalMs
      : undefined,
    traeToolSimulationEnabled: fields.has("traeToolSimulationEnabled")
      ? surface.driverOptions.traeToolSimulationEnabled
      : undefined,
    codexRoutingHintEnabled: fields.has("codexRoutingHintEnabled")
      ? surface.driverOptions.codexRoutingHintEnabled
      : undefined,
  } satisfies NonNullable<ProviderBundleSurfaceWriteDraft["driverOptions"]>;
}

function surfaceWriteDraft(
  draft: ProviderBundleEditorDraft,
  family: ProviderFamilySpec,
  surface: BundleSurfaceEditorDraft,
): ProviderBundleSurfaceWriteDraft {
  const profile = profileById(surface.profileId);
  if (!profile) throw new Error(`Unknown profile ${surface.profileId}`);
  const endpoint = profileAllowsEndpointEditing(profile)
    ? family.endpointScope === "bundle"
      ? draft.endpoint.trim()
      : surface.endpoint.trim()
    : "";
  return {
    app: surface.app,
    enabled: surface.enabled,
    profileId: surface.profileId,
    requestFilter: draft.modelPolicyScope === "per_app" && surface.modelPolicy === "passthrough"
      ? normalizeRequestFilter(surface.requestFilter) : undefined,
    modelPolicy:
      draft.modelPolicyScope === "per_app" &&
      profileHasConfigurableModelPolicy(profile)
        ? surface.modelPolicy
        : undefined,
    upstreamModel:
      draft.modelPolicyScope === "per_app" &&
      profileHasConfigurableModelPolicy(profile) &&
      surface.modelPolicy === "single"
        ? surface.upstreamModel.trim()
        : undefined,
    endpoint: endpoint || undefined,
    driverOptions: typedDriverOptions(surface),
    extraHeaders:
      profile.formComposition === "custom"
        ? surface.headers
            .filter((header) => !header.removed && header.name.trim())
            .map((header) => header.name.trim())
        : undefined,
    customBinding:
      profile.formComposition === "custom" ? surface.customBinding : undefined,
    credentialPatches:
      profile.formComposition === "custom"
        ? customCredentialPatches(surface)
        : undefined,
  };
}

function validateEndpoint(endpoint: string, required: boolean): boolean {
  if (!endpoint.trim()) return !required;
  try {
    const parsed = new URL(endpoint);
    return (
      /^https?:$/.test(parsed.protocol) &&
      !parsed.username &&
      !parsed.password &&
      Boolean(parsed.hostname)
    );
  } catch {
    return false;
  }
}

function validateDuration(value: string, min: number, max: number): boolean {
  if (!value.trim()) return true;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) && parsed >= min && parsed <= max;
}

export type BundleValidationField =
  | "family"
  | "name"
  | "surfaces"
  | "testApp"
  | "testModel"
  | "surfaceTestModel"
  | "timeoutSeconds"
  | "streamFirstByteTimeoutSeconds"
  | "streamIdleTimeoutSeconds"
  | "account"
  | "credential"
  | "awsRegion"
  | "modelScope"
  | "modelPolicy"
  | "upstreamModel"
  | "endpoint"
  | "customBinding"
  | "authField"
  | "surfaceSecret"
  | "headers";

export interface BundleValidationIssue {
  quiet?: boolean;
  code: string;
  field: BundleValidationField;
  message: string;
  surface?: CoreProviderApp;
  slot?: string;
}

function issue(
  code: string,
  field: BundleValidationField,
  message: string,
  surface?: CoreProviderApp,
  slot?: string,
): BundleValidationIssue {
  return { code, field, message, ...(surface && { surface }), ...(slot && { slot }) };
}

// Stored empty lists are normalized on read. In an edit, an explicit empty
// list means the user is still choosing models and must never be saved.
export function* requestFilterIssues(draft: ProviderBundleEditorDraft): Generator<BundleValidationIssue> {
  const policies = draft.modelPolicyScope === "global" ? [draft] : draft.surfaces;
  for (const policy of policies) {
    if (policy.modelPolicy !== "passthrough" || !policy.requestFilter) continue;
    const filter = normalizeRequestFilter(policy.requestFilter);
    const app = "app" in policy ? policy.app : undefined;
    if (!filter) {
      yield {
        ...issue("requestFilterEmpty", "modelPolicy", "Select at least one model or allow all models", app),
        quiet: !policy.requestFilter.showEmptyError,
      };
    } else if (filter.models.length > 100 || !filter.models.every(validRequestModelId)) {
      yield issue("requestFilterInvalid", "modelPolicy", "Enter 1–100 exact request model IDs", app);
    }
  }
}

export function* bundleValidationIssues(
  draft: ProviderBundleEditorDraft,
): Generator<BundleValidationIssue> {
  const family = familyById(draft.familyId);
  if (!family) {
    yield issue(
      "familyUnavailable",
      "family",
      "Provider family is unavailable",
    );
    return;
  }
  if (!draft.name.trim()) {
    yield issue("nameRequired", "name", "Provider name is required");
  }
  if (!draft.surfaces.some((surface) => surface.enabled)) {
    yield issue(
      "surfaceRequired",
      "surfaces",
      "Enable at least one API Surface",
    );
  }
  if (draft.testModel.trim().length > 256) {
    yield issue("testModelTooLong", "testModel", "Test model is too long");
  }
  const longSurfaceTests = (
    Object.entries(draft.surfaceTestModels) as Array<[CoreProviderApp, string]>
  ).filter(([, model]) => model.trim().length > 256);
  for (const longSurfaceTest of longSurfaceTests) {
    yield issue(
      "surfaceTestModelTooLong",
      "surfaceTestModel",
      "Surface test model is too long",
      longSurfaceTest[0],
    );
  }
  if (!validateDuration(draft.transport.timeoutSeconds, 1, 3_600)) {
    yield issue(
      "timeoutInvalid",
      "timeoutSeconds",
      "Provider request timeout is invalid",
    );
  }
  if (
    !validateDuration(draft.transport.streamFirstByteTimeoutSeconds, 1, 600)
  ) {
    yield issue(
      "firstByteTimeoutInvalid",
      "streamFirstByteTimeoutSeconds",
      "Provider first-byte timeout is invalid",
    );
  }
  if (!validateDuration(draft.transport.streamIdleTimeoutSeconds, 1, 3_600)) {
    yield issue(
      "idleTimeoutInvalid",
      "streamIdleTimeoutSeconds",
      "Provider stream idle timeout is invalid",
    );
  }
  const credentialProfile = profileById(family.credentialProfileId);
  if (!credentialProfile) {
    yield issue(
      "credentialProfileUnavailable",
      "credential",
      "Credential profile is unavailable",
    );
    return;
  }
  if (
    credentialProfile.credentialPolicy.mode === "managed_account" &&
    !draft.accountId
  ) {
    yield issue("accountRequired", "account", "Select an OAuth account");
  }
  if (
    credentialProfile.credentialPolicy.mode === "managed_account" &&
    draft.accountId && draft.accountGeneration == null
  ) {
    yield issue(
      "accountIdentityUnavailable",
      "account",
      "OAuth account identity is unavailable",
    );
  }
  const usageSlots = usageCredentialSlots(family);
  const kept = (slot: string) => {
    const secret = draft.secrets[slot];
    return !!secret && (!!secret.value.trim() || (secret.configured && !secret.clear));
  };
  const partialUsageKeys = usageSlots.some(kept);
  for (const [slot, secret] of Object.entries(draft.secrets)) {
    if (usageSlots.includes(slot) && partialUsageKeys && !kept(slot)) {
      yield issue(
        "usageKeyIncomplete",
        "credential",
        "Fill in both usage keys or leave both empty", undefined, slot,
      );
    }
    const optional = slot.endsWith("/AWS_SESSION_TOKEN") || usageSlots.includes(slot);
    if (!optional && !secret.configured && !secret.value.trim()) {
      yield issue(
        "credentialRequired",
        "credential",
        "Configure the required credential", undefined, slot,
      );
    }
    if (!optional && secret.clear) {
      yield issue(
        "requiredCredentialCannotClear",
        "credential",
        "A required credential cannot be cleared", undefined, slot,
      );
    }
  }
  if (credentialProfile.formComposition === "aws" && !draft.awsRegion.trim()) {
    yield issue("awsRegionRequired", "awsRegion", "AWS region is required");
  }
  if (
    credentialProfile.formComposition === "aws" &&
    draft.awsRegion.trim() && !/^[A-Za-z0-9-]{1,64}$/.test(draft.awsRegion.trim())
  ) {
    yield issue("awsRegionInvalid", "awsRegion", "AWS region is invalid");
  }
  if (
    requiresPerAppModelPolicy(family) &&
    draft.modelPolicyScope !== "per_app"
  ) {
    yield issue(
      "perAppModelRequired",
      "modelScope",
      "This Provider requires independent App model policies",
    );
  }
  yield* requestFilterIssues(draft);
  if (draft.modelPolicyScope === "global") {
    const allowedModelPolicies = modelPoliciesForFamily(family);
    if (!allowedModelPolicies.includes(draft.modelPolicy)) {
      yield issue(
        "modelPolicyInvalid",
        "modelPolicy",
        "Provider model policy is invalid",
      );
    }
    if (draft.modelPolicy === "single" && !draft.upstreamModel.trim()) {
      yield {
        ...issue("upstreamModelRequired", "upstreamModel", "Upstream model is required"),
        quiet: draft.showEmptyModelError === undefined ? undefined : !draft.showEmptyModelError,
      };
    }
  } else if (!supportsPerAppModelPolicy(family)) {
    yield issue(
      "perAppModelUnsupported",
      "modelScope",
      "This Provider does not support independent App model policies",
    );
  }
  // Interfaces that follow the shared connection report one problem, not one each.
  const reported = new Set<string>();
  for (const surface of draft.surfaces) {
    const profile = profileById(surface.profileId);
    if (!profile) {
      yield issue(
        "profileUnavailable",
        "surfaces",
        `Profile ${surface.profileId} is unavailable`,
        surface.app,
      );
      continue;
    }
    if (
      draft.modelPolicyScope === "per_app" &&
      profileHasConfigurableModelPolicy(profile)
    ) {
      if (!modelPoliciesForProfile(profile).includes(surface.modelPolicy)) {
        yield issue(
          "surfaceModelPolicyInvalid",
          "modelPolicy",
          `${surface.app} model policy is invalid`,
          surface.app,
        );
      }
      if (surface.modelPolicy === "single" && !surface.upstreamModel.trim()) {
        yield {
          ...issue("surfaceUpstreamModelRequired", "upstreamModel", `${surface.app} upstream model is required`, surface.app),
          quiet: surface.showEmptyModelError === undefined ? undefined : !surface.showEmptyModelError,
        };
      }
    }
    if (profileAllowsEndpointEditing(profile)) {
      const endpoint =
        family.endpointScope === "bundle" ? draft.endpoint : surface.endpoint;
      if (
        !validateEndpoint(
          endpoint,
          profile.endpointPolicy === "custom" && surface.enabled,
        )
      ) {
        const own = family.endpointScope === "surface" && !surface.follows;
        if (own) {
          yield issue("endpointInvalid", "endpoint", `${surface.app} endpoint is invalid`, surface.app);
        } else if (!reported.has("endpoint")) {
          reported.add("endpoint");
          yield issue("sharedEndpointInvalid", "endpoint", "Enter a valid API address");
        }
      }
    }
    if (profile.formComposition === "custom") {
      const policy = customPolicyForProfile(profile);
      if (
        !surface.customBinding ||
        !policy?.protocols.includes(surface.customBinding.upstreamProtocol) ||
        !customAuthSchemesForProtocol(
          profile,
          surface.customBinding.upstreamProtocol,
        ).includes(surface.customBinding.authScheme)
      ) {
        yield issue(
          "customBindingInvalid",
          "customBinding",
          `${surface.app} custom protocol binding is invalid`,
          surface.app,
        );
        continue;
      }
      const authScheme = surface.customBinding.authScheme;
      const apiKeyField = surface.driverOptions.apiKeyField?.trim();
      if (
        (authScheme === "custom_header" || authScheme === "query") &&
        !apiKeyField
      ) {
        yield issue(
          "authFieldRequired",
          "authField",
          `${surface.app} authentication field is required`,
          surface.app,
        );
      }
      if (
        authScheme === "custom_header" &&
        (!/^[!#$%&'*+.^_`|~0-9A-Za-z-]+$/.test(apiKeyField ?? "") ||
          CUSTOM_AUTH_HEADER_DENYLIST.has(apiKeyField?.toLowerCase() ?? ""))
      ) {
        yield issue(
          "authHeaderInvalid",
          "authField",
          `${surface.app} authentication header name is invalid`,
          surface.app,
        );
      }
      if (
        surface.enabled &&
        !surface.secret.configured &&
        !surface.secret.value.trim()
      ) {
        if (!surface.follows) {
          yield issue(
            "surfaceCredentialRequired",
            "surfaceSecret",
            `${surface.app} authentication credential is required`,
            surface.app,
          );
        } else if (!reported.has("secret")) {
          reported.add("secret");
          // A stored Key is write-only, so it cannot be copied to a new interface.
          yield draft.shared?.secret.configured
            ? issue("sharedCredentialReenter", "surfaceSecret", "Enter the Key again for the new interface")
            : issue("sharedCredentialRequired", "surfaceSecret", "Enter the API Key");
        }
      }
      const names = new Set<string>();
      for (const header of surface.headers.filter((item) => !item.removed)) {
        const trimmedName = header.name.trim();
        const name = trimmedName.toLowerCase();
        if (
          !/^[!#$%&'*+.^_`|~0-9a-z-]+$/.test(name) ||
          EXTRA_HEADER_DENYLIST.has(name) ||
          names.has(name)
        ) {
          yield issue(
            "headerNameInvalid",
            "headers",
            `${surface.app} custom header name is invalid or repeated`,
            surface.app,
          );
        }
        names.add(name);
        if (
          header.originalName != null &&
          header.originalName !== trimmedName &&
          !header.value.trim()
        ) {
          yield issue(
            "headerRenameRequiresValue",
            "headers",
            `${surface.app} custom header value must be re-entered after renaming`,
            surface.app,
          );
        }
        if (!header.configured && !header.value.trim()) {
          yield issue(
            "headerValueRequired",
            "headers",
            `${surface.app} custom header value is required`,
            surface.app,
          );
        }
      }
    }
  }
}

export function validateProviderBundleDraftIssue(draft: ProviderBundleEditorDraft): BundleValidationIssue | null {
  return bundleValidationIssues(draft).next().value ?? null;
}

export function validateProviderBundleDraft(
  draft: ProviderBundleEditorDraft,
): string | null {
  return validateProviderBundleDraftIssue(draft)?.message ?? null;
}

export function toProviderBundleWriteDraft(
  draft: ProviderBundleEditorDraft,
): ProviderBundleWriteDraft {
  draft = normalizeBundleTestApp(draft);
  const family = familyById(draft.familyId);
  if (!family) throw new Error(`Unknown family ${draft.familyId}`);
  return {
    id: draft.id,
    familyId: draft.familyId,
    name: draft.name.trim(),
    websiteUrl: bundleWebsite(family, draft.websiteUrl.trim()) || undefined,
    notes: draft.notes.trim() || undefined,
    icon: draft.icon,
    iconColor: draft.iconColor,
    buddyLoginSite: draft.buddyLoginSite,
    requestFilterVersion: 1,
    requestFilter: draft.modelPolicyScope === "global" && draft.modelPolicy === "passthrough"
      ? normalizeRequestFilter(draft.requestFilter) : undefined,
    modelPolicyScope: draft.modelPolicyScope,
    modelPolicy:
      draft.modelPolicyScope === "global" ? draft.modelPolicy : undefined,
    upstreamModel:
      draft.modelPolicyScope === "global" && draft.modelPolicy === "single"
        ? draft.upstreamModel.trim()
        : undefined,
    testApp: draft.testApp,
    testModel: draft.testModel.trim() || undefined,
    surfaceTestModels: Object.fromEntries(
      Object.entries(draft.surfaceTestModels)
        .map(([app, model]) => [app, model.trim()])
        .filter(([, model]) => model),
    ),
    transport: {
      timeoutMs: optionalSecondsAsMilliseconds(draft.transport.timeoutSeconds),
      streamFirstByteTimeoutMs: optionalSecondsAsMilliseconds(
        draft.transport.streamFirstByteTimeoutSeconds,
      ),
      streamIdleTimeoutMs: optionalSecondsAsMilliseconds(
        draft.transport.streamIdleTimeoutSeconds,
      ),
    },
    managedAccount:
      credentialProfileForFamily(family)?.credentialPolicy.mode ===
        "managed_account" && draft.accountGeneration != null
        ? {
            accountId: draft.accountId,
            authIdentityGeneration: draft.accountGeneration,
          }
        : undefined,
    awsRegion:
      credentialProfileForFamily(family)?.formComposition === "aws"
        ? draft.awsRegion.trim()
        : undefined,
    surfaces: draft.surfaces.map((surface) =>
      surfaceWriteDraft(draft, family, surface),
    ),
    credentialPatches: secretPatches(draft.secrets),
    expectedRevision: draft.expectedRevision,
    clientRequestId: draft.clientRequestId,
  };
}

function credentialProfileForFamily(family: ProviderFamilySpec) {
  return profileById(family.credentialProfileId);
}

export function familyCredentialSlots(
  family: ProviderFamilySpec,
): Array<{ logical: string; pointer: string }> {
  return credentialSlotsForFamily(family);
}
