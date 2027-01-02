export type UsageApp = "claude" | "codex" | "gemini";
export type UsageAppFilter = "all" | UsageApp;

export const USAGE_APPS: readonly UsageApp[] = ["claude", "codex", "gemini"];

export type UsageOutcome =
  | "pending"
  | "success"
  | "client_error"
  | "rate_limited"
  | "upstream_error"
  | "timeout"
  | "interrupted"
  | "internal_error";

export type UsageState =
  | "pending"
  | "observed"
  | "missing"
  | "not_applicable"
  | "parse_error"
  | "interrupted";

export interface UsageMetrics {
  requestCount: number;
  successCount: number;
  failureCount: number;
  serviceFailureCount: number;
  stoppedCount: number;
  blockedCount: number;
  rejectedCount: number;
  unknownFailureCount: number;
  missingUsageOnSuccessCount: number;
  pendingCount: number;
  processedTokens: number;
  freshInputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  supplementalTokens: number;
  observedUsageCount: number;
  missingUsageCount: number;
  parseErrorUsageCount: number;
  interruptedUsageCount: number;
  successRate: number;
  usageCoverage: number;
  averageEndToEndMs?: number | null;
  averageUpstreamMs?: number | null;
  averageFirstTokenMs?: number | null;
  lastRequestAtMs?: number | null;
}

export interface UsageSurface {
  app: UsageApp;
  metrics: UsageMetrics;
}

export const BLOCK_REASONS = [
  "user_exhausted", "user_expired", "unauthorized", "owner_only", "app_not_allowed", "user_parallel_limit",
  "share_parallel_limit", "share_exhausted", "share_expired", "share_paused", "quota_unavailable", "model_not_allowed", "capability_disabled",
] as const;
export type BlockReason = typeof BLOCK_REASONS[number];
export const isParallelBlock = (reason: BlockReason) =>
  reason === "user_parallel_limit" || reason === "share_parallel_limit";

export interface ShareBlock {
  operations?: import("@/lib/share-capabilities").ShareOperation[];
  reason: BlockReason;
  limit?: number | null;
}

export interface BlockedCaller extends ShareBlock {
  operation?: import("@/lib/share-capabilities").ShareOperation;
  app?: UsageApp;
  models?: { model: string | null; count: number }[];
  omittedModelCount?: number;
  /** Distinct named models in the share alert, including omitted names. */
  alertModelCount?: number;
  shareId: string;
  shareName?: string | null;
  userEmail: string;
  count: number;
  lastAtMs: number;
  /** null when the current limit cannot be checked. */
  active: boolean | null;
}

export interface UsageOverview {
  blockedCallers?: BlockedCaller[];
  omittedBlockedCallerCount?: number;
  metrics: UsageMetrics;
  surfaces: UsageSurface[];
  serviceFailures: {
    bundleId: string;
    providerName: string;
    reason: ServiceFailureReason;
    count: number;
    lastAtMs: number;
  }[];
  omittedServiceFailureCount: number;
}

export interface UsageTrendPoint {
  startMs: number;
  endMs: number;
  metrics: UsageMetrics;
}

export const SERVICE_FAILURE_REASONS = ["auth", "quota", "rate_limit", "timeout", "network", "upstream", "response", "local"] as const;
export type ServiceFailureReason = typeof SERVICE_FAILURE_REASONS[number];
export type FailureClass = "service" | "stopped" | "blocked" | "rejected" | "unknown";

export type UsageEntry = Pick<UsageFilters, "app" | "bundleId" | "outcome" | "shareId" | "failure">;

export interface BundleSurfaceUsage {
  failing?: {
    count: number;
    sinceMs: number;
    lastAtMs: number;
    statusCode: number;
    reason: ServiceFailureReason | "unknown";
  } | null;
  app: UsageApp;
  providerId: string;
  providerType: string;
  metrics: UsageMetrics;
}

export interface ProviderBundleUsage {
  bundleId: string;
  providerName: string;
  familyId?: string | null;
  supportedApps: UsageApp[];
  metrics: UsageMetrics;
  surfaces: BundleSurfaceUsage[];
}

export interface ModelUsage {
  app: UsageApp;
  actualModel: string;
  requestedModels: string[];
  metrics: UsageMetrics;
}

export interface ShareUserUsage {
  userEmail: string;
  metrics: UsageMetrics;
}

export interface ShareUsage {
  shareId: string;
  shareName?: string | null;
  shareSlug?: string | null;
  metrics: UsageMetrics;
  users: ShareUserUsage[];
}

export interface ValueFacet {
  value: string;
  requestCount: number;
}

export interface BundleFacet {
  bundleId: string;
  providerName: string;
  supportedApps: UsageApp[];
  requestCount: number;
}

export interface ShareFacet {
  shareId: string;
  shareName?: string | null;
  shareSlug?: string | null;
  requestCount: number;
}

export interface UserFacet {
  userEmail: string;
  requestCount: number;
}

export interface ModelFacet {
  app: UsageApp;
  actualModel: string;
  requestCount: number;
}

export interface UsageFacets {
  surfaces: ValueFacet[];
  bundles: BundleFacet[];
  shares: ShareFacet[];
  users: UserFacet[];
  models: ModelFacet[];
  outcomes: ValueFacet[];
  usageStates: ValueFacet[];
  /** Agent client family keys, plus `unrecorded` for logs without one. */
  clients: ValueFacet[];
}

/** Usage of one self-reported agent client version; observation only. */
export interface ClientUsage {
  /** Family key from `assets/contract/agent-clients.json`, or `unrecorded`. */
  clientFamily: string;
  clientVersion?: string | null;
  metrics: UsageMetrics;
  failureOutcomes: ValueFacet[];
  failureKinds: ValueFacet[];
  /** Complete overview counts, absent on older Clients. */
  failureReasons?: Partial<Record<ServiceFailureReason | Exclude<FailureClass, "service">, number>>;
  lastSuccessAtMs?: number | null;
  lastFailureAtMs?: number | null;
}

export interface UsageRequest {
  requestId: string;
  recordKind: "user_inference" | "internal_supplemental" | "health_probe";
  parentRequestId?: string | null;
  app: UsageApp;
  bundleId: string;
  familyId?: string | null;
  supportedApps: UsageApp[];
  providerId: string;
  providerName: string;
  providerType: string;
  profileId?: string | null;
  accountRef?: string | null;
  accountDisplay?: string | null;
  authIdentityGeneration?: number | null;
  model?: string | null;
  requestAgent?: string | null;
  clientFamily?: string | null;
  clientVersion?: string | null;
  sessionId?: string | null;
  requestedModel?: string | null;
  actualModel?: string | null;
  actualModelSource?: string | null;
  requestedReasoningEffort?: string | null;
  effectiveReasoningEffort?: string | null;
  clientServiceTier?: string | null;
  effectiveServiceTier?: string | null;
  serviceTierDecision?: string | null;
  statusCode: number;
  outcome: UsageOutcome;
  shareBlock?: ShareBlock;
  failureClass?: FailureClass | null;
  serviceFailureReason?: ServiceFailureReason | null;
  failureKind?: string | null;
  errorMessage?: string | null;
  durationMs: number;
  startedAtMs: number;
  completedAtMs: number;
  endToEndDurationMs: number;
  upstreamDurationMs: number;
  attemptCount: number;
  firstTokenMs?: number | null;
  rawInputTokens?: number | null;
  inputTokens?: number | null;
  outputTokens?: number | null;
  cacheReadTokens?: number | null;
  cacheCreationTokens?: number | null;
  totalTokens?: number | null;
  imageCount?: number | null;
  imageBytes?: number | null;
  imageFormat?: string | null;
  imageWidth?: number | null;
  imageHeight?: number | null;
  imageSize?: string | null;
  shareId?: string | null;
  shareSlug?: string | null;
  shareName?: string | null;
  userEmail?: string | null;
  dataSource?: string | null;
  isStreaming: boolean;
  streamStatus?: string | null;
  usageState: UsageState;
  usageRevision: number;
  usageEstimated: boolean;
  userCountry?: string | null;
  userCountryIso3?: string | null;
}

export interface UsageResponseMeta {
  fromMs: number;
  toMs: number;
  generatedAtMs: number;
}

export interface UsageResponse<T> {
  scanMs?: number;
  data: T;
  meta: UsageResponseMeta;
}

export interface UsageRequestPageMeta extends UsageResponseMeta {
  total: number;
  nextCursor?: string | null;
}

export interface UsageRequestPage extends UsageResponse<UsageRequest[]> {
  meta: UsageRequestPageMeta;
}

export interface UsageFilters {
  app?: UsageApp;
  bundleId?: string;
  shareId?: string;
  userEmail?: string;
  actualModel?: string;
  outcome?: UsageOutcome | "failed";
  failure?: FailureClass | ServiceFailureReason | BlockReason;
  usageState?: UsageState | "missing_on_success" | "reported_tokens";
  clientFamily?: string;
}

export type UsageRangePreset = "today" | "1d" | "7d" | "14d" | "30d" | "custom";

export interface UsageRangeSelection {
  preset: UsageRangePreset;
  customStartDate?: number;
  customEndDate?: number;
  liveEndTime?: boolean;
}

export function hasObservedUsage(log: { usageState?: string | null }): boolean {
  return log.usageState === "observed";
}

export function usageToken(value?: number | null): number {
  return value ?? 0;
}

export function requestProcessedTokens(log: UsageRequest): number {
  return (
    usageToken(log.inputTokens) +
    usageToken(log.outputTokens) +
    usageToken(log.cacheReadTokens) +
    usageToken(log.cacheCreationTokens)
  );
}

export type RecentShareRequest = Pick<UsageRequest,
  "startedAtMs" | "endToEndDurationMs" | "outcome" | "failureClass" |
  "failureKind" | "streamStatus" | "shareBlock" | "serviceFailureReason"
>;
