import type { TFunction } from "i18next";
import type { BlockedCaller, RecentShareRequest, ShareFacet, UsageMetrics, UsageRequest } from "@/types/usage";

/** The recent Share rows carry no end time; the server already reports 0 when it is unknown. */
export function requestDurationMs(
  row: Pick<UsageRequest, "outcome" | "endToEndDurationMs"> & Partial<Pick<UsageRequest, "completedAtMs">>,
) {
  return row.completedAtMs !== 0 && row.outcome !== "pending" && row.endToEndDurationMs > 0
    ? row.endToEndDurationMs : 0;
}

export function formatDurationMs(ms?: number | null) {
  return ms && ms > 0 ? `${Math.round(ms)} ms` : "—";
}

export function usageService(t: TFunction, row: Pick<UsageRequest, "bundleId" | "providerName" | "shareName">) {
  if (row.bundleId === "unresolved-route" || row.bundleId === "pending-route") {
    return { name: row.shareName || t("usage.noService", "未选定服务"), id: undefined };
  }
  return { name: row.providerName, id: row.bundleId };
}

type ServiceRow = Pick<UsageRequest, "bundleId" | "providerName" | "shareName"> & { providerId?: string };
type UsageName = ServiceRow | Omit<ShareFacet, "requestCount">;

function usageName(t: TFunction, row: UsageName) {
  if ("bundleId" in row) {
    const { name, id } = usageService(t, row);
    if (!id) return { name, id };
    const label = name?.trim();
    return { name: label === id || label === row.providerId ? undefined : label, id };
  }
  const name = [row.shareName, row.shareSlug].find(value => value?.trim() && value !== row.shareId);
  return { name: name?.trim(), id: row.shareId };
}

export interface UsageLabel { name: string; shortId?: string; text: string }

// Count distinct IDs within this view. Repeated requests for one service are not a name collision.
export function usageLabels(t: TFunction, rows: readonly UsageName[]) {
  const first = new Map<string, string>();
  const duplicates = new Set<string>();
  for (const row of rows) {
    const { name, id } = usageName(t, row);
    if (!name || !id) continue;
    if (first.has(name) && first.get(name) !== id) duplicates.add(name);
    first.set(name, id);
  }
  return (row: UsageName): UsageLabel => {
    const { name, id } = usageName(t, row);
    const label = name || ("bundleId" in row ? t("usage.deletedService") : t("usage.deletedShare"));
    const shortId = !name || duplicates.has(name) ? id?.slice(0, 8) : undefined;
    return { name: label, shortId, text: shortId ? `${label} · ${shortId}` : label };
  };
}

export function usageModel(t: TFunction, model?: string | null) {
  return !model || model === "unknown" ? t("usage.unknownModel", "未知") : model;
}

export function blockedModels(t: TFunction, caller: BlockedCaller) {
  const models = caller.models ?? [];
  const missing = models.find(item => !item.model);
  if (models.length <= 1 && !caller.omittedModelCount) return models[0]?.model || t("usage.modelUnrecorded");
  const items = models.filter(item => item.model).map(({ model, count }) => `${model} × ${count}`);
  if (caller.omittedModelCount) items.push(t("usage.moreBlockedModels", { count: caller.omittedModelCount }));
  if (missing) items.push(`${t("usage.modelUnrecorded")} × ${missing.count}`);
  return items.join(" · ");
}

export function modelBlockAlert(t: TFunction, callers: BlockedCaller[]) {
  // The overview already groups by share, normalized email and reason.
  const rows = callers.filter(row => row.reason === "model_not_allowed" && row.active === true && row.count >= 3);
  if (!rows.length) return;
  const counts = new Map<string, number>();
  let count = 0;
  for (const row of rows) {
    count += row.count;
    for (const item of row.models ?? []) {
      if (item.model) counts.set(item.model, (counts.get(item.model) ?? 0) + item.count);
    }
  }
  const names = [...counts].sort((a, b) => b[1] - a[1]).slice(0, 2).map(([model]) => model);
  const total = rows[0].alertModelCount ?? counts.size + (rows[0].omittedModelCount ?? 0);
  const list = names.join(t("usage.blockAlert.modelSeparator"));
  const models = total > 2 ? t("usage.blockAlert.modelList", { models: list, count: total }) : list;
  if (rows.length === 1) {
    return t("usage.blockAlert.model_not_allowed", { email: rows[0].userEmail, models, count });
  }
  return t("usage.blockAlert.modelMultiple", { people: rows.length, models, count });
}

export function isFailedRequest(row: RecentShareRequest) {
  return row.outcome !== "success" && row.outcome !== "pending";
}

// The request API groups incomplete responses under upstream and can report
// unavailable models as rejections. Only refine these with explicit codes.
export function requestServiceReason(row: RecentShareRequest) {
  if (row.failureClass === "stopped" || row.failureClass === "blocked") return;
  if (row.serviceFailureReason && row.serviceFailureReason !== "upstream") return row.serviceFailureReason;
  switch (row.failureKind) {
    case "upstream_model_rejected":
    case "modelNotFound":
    case "model_not_found":
    case "model_not_available":
    case "tokenswitch_devin_model_access_denied":
      return "model";
    case "upstream_closed_before_terminal":
    case "streamIncomplete":
    case "stream_incomplete":
    case "empty_incomplete_response":
      return "incomplete";
    default:
      return row.streamStatus === "missing_terminal" || row.streamStatus === "incomplete"
        ? "incomplete" : row.serviceFailureReason;
  }
}

export function disabledTools(t: TFunction, operations?: import("@/lib/share-capabilities").ShareOperation[]) {
  return operations?.length
    ? operations.map(op => t("share.grantMedia.operations." + op.replace(".", "_"))).join(t("connection.fileSeparator"))
    : t("usage.builtInTools");
}

const SERVER_TOOL_FAILURES = ["web_search_unsupported", "web_fetch_unsupported", "code_execution_unsupported", "server_tool_unsupported"];

/** The service's upstream lacks a tool it would have to run itself. */
export function isServerToolFailure(row: Pick<RecentShareRequest, "failureKind">) {
  return SERVER_TOOL_FAILURES.includes(row.failureKind ?? "");
}

export function outcomeLabelKey(row: RecentShareRequest) {
  if (row.outcome === "success" || row.outcome === "pending") return `usage.outcomeValue.${row.outcome}`;
  if (row.failureKind === "context_length_exceeded" && row.failureClass !== "stopped") return "usage.contextLengthExceeded";
  if (isServerToolFailure(row) && row.failureClass !== "stopped") {
    return row.failureKind === "web_search_unsupported" ? "share.people.noSearch" : `usage.serverToolUnsupported.${row.failureKind}`;
  }
  if (row.failureKind === "server_restarted") return "usage.serverRestarted";
  if (row.failureKind === "SHARE_CAPABILITY_DISABLED" && !row.shareBlock) return "usage.builtInDisabled";
  if (row.shareBlock?.reason === "model_not_allowed") return "usage.modelNotAllowed";
  if (row.shareBlock) return `usage.blockReason.${row.shareBlock.reason}`;
  const reason = requestServiceReason(row);
  if (reason === "model") return "usage.modelUnavailable";
  return reason
    ? `usage.serviceFailure.${reason}`
    : `usage.failureClass.${row.failureClass ?? "unknown"}`;
}

export function successRate(metrics?: Pick<UsageMetrics, "successCount" | "serviceFailureCount" | "unknownFailureCount">) {
  if (!metrics) return "-";
  const total = metrics.successCount + metrics.serviceFailureCount + metrics.unknownFailureCount;
  return total ? `${(100 * metrics.successCount / total).toFixed(1)}%` : "-";
}

export function parseFiniteNumber(value: unknown): number | null {
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }

  if (typeof value === "string") {
    const parsed = Number.parseFloat(value);
    return Number.isFinite(parsed) ? parsed : null;
  }

  return null;
}

export function requestTokenAmount(t: TFunction, value: number, locale: string, estimated: boolean) {
  const formatted = fmtInt(value, locale);
  return estimated ? t("usage.estimatedTokens", { value: formatted }) : formatted;
}

export function fmtInt(
  value: unknown,
  locale?: string,
  fallback: string = "--",
): string {
  const num = parseFiniteNumber(value);
  if (num == null) return fallback;
  return new Intl.NumberFormat(locale).format(Math.trunc(num));
}

function normalizeLanguageTag(language: string): string {
  return language.toLowerCase().replace(/_/g, "-");
}

function isTraditionalChineseLanguage(normalizedLanguage: string): boolean {
  return (
    normalizedLanguage === "zh-tw" ||
    normalizedLanguage.startsWith("zh-hant") ||
    normalizedLanguage.startsWith("zh-hk") ||
    normalizedLanguage.startsWith("zh-mo")
  );
}

export function getLocaleFromLanguage(language: string): string {
  if (!language) return "en-US";
  const normalized = normalizeLanguageTag(language);
  if (normalized === "zh") return "zh-CN";
  if (isTraditionalChineseLanguage(normalized)) {
    return "zh-TW";
  }
  if (normalized.startsWith("zh")) return "zh-CN";
  if (normalized.startsWith("ja")) return "ja-JP";
  return "en-US";
}

interface I18nLike {
  resolvedLanguage?: string;
  language?: string;
}

export function getResolvedLang(i18n: I18nLike): string {
  return i18n.resolvedLanguage || i18n.language || "en";
}

/**
 * Token 数量的紧凑显示。
 *
 * Why: 中日文用户期待 "亿/万" 量纲；英文用户期待 K/M/B。共用同一份格式化
 * 逻辑避免 Hero 卡和分应用卡显示不一致。`compactDecimals=2` 用于 Hero
 * 大数副标（更精确），默认 1 位用于卡片副字段。
 */
export function formatTokensShort(
  value: number,
  lang: string,
  compactDecimals: 1 | 2 = 1,
): string {
  if (!Number.isFinite(value) || value <= 0) return "0";
  const decimals = compactDecimals;
  const normalizedLang = normalizeLanguageTag(lang);
  if (isTraditionalChineseLanguage(normalizedLang)) {
    if (value >= 1e8) return `${(value / 1e8).toFixed(2)} 億`;
    if (value >= 1e4) return `${(value / 1e4).toFixed(decimals)} 萬`;
    return value.toLocaleString("zh-TW");
  }
  if (normalizedLang.startsWith("zh") || normalizedLang.startsWith("ja")) {
    if (value >= 1e8) return `${(value / 1e8).toFixed(2)} 亿`;
    if (value >= 1e4) return `${(value / 1e4).toFixed(decimals)} 万`;
    return value.toLocaleString();
  }
  if (value >= 1e9) return `${(value / 1e9).toFixed(2)}B`;
  if (value >= 1e6) return `${(value / 1e6).toFixed(2)}M`;
  if (value >= 1e3) return `${(value / 1e3).toFixed(decimals)}K`;
  return value.toLocaleString();
}
