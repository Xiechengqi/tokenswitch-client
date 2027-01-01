import i18n from "i18next";
import { safeErrorDetail, sensitiveErrorDetail } from "@/utils/errorUtils";

export const workspaceMessages = new Map([
  ["provider_reauthorization_required", "buddyAuth.required"],
  ["provider_reauthorization_mismatch", "buddyAuth.mismatch"],
  ["provider_oauth_flow_expired", "buddyAuth.expired"],
  ["provider_access_denied", "buddyAuth.accessDenied"],
  ["provider_rate_limited", "buddyAuth.rateLimited"],
  ["provider_upstream_unavailable", "buddyAuth.unavailable"],
  ["provider_oauth_state_mismatch", "operationError.wrongLogin"],
  ["provider_oauth_code_invalid", "operationError.invalidCode"],
  ["provider_oauth_code_rejected", "operationError.rejected"],
  ["provider_oauth_account_missing", "operationError.accountMissingAfterLogin"],
  ["account_import_invalid", "operationError.badImport"],
  ["tokenswitch_provider_revision_conflict", "operationError.revision"],
  ["tokenswitch_provider_preview_conflict", "operationError.revision"],
  ["tokenswitch_provider_bundle_share_conflict", "operationError.failed"],
  ["tokenswitch_share_revision_conflict", "operationError.revision"],
  ["tokenswitch_share_user_grant_revision_conflict", "operationError.revision"],
  ["tokenswitch_account_revision_conflict", "operationError.revision"],
  ["tokenswitch_account_credentials_changed", "operationError.revision"],
  ["quota_revision_conflict", "operationError.revision"],
  ["tokenswitch_provider_not_found", "operationError.serviceGone"],
  ["tokenswitch_share_not_found", "operationError.shareGone"],
  ["tokenswitch_account_not_found", "operationError.accountGone"],
  ["tokenswitch_codex_account_not_found", "operationError.accountGone"],
  ["tokenswitch_codex_active_account_not_found", "operationError.accountGone"],
  ["tokenswitch_provider_already_shared", "operationError.alreadyShared"],
  ["tokenswitch_provider_in_use", "operationError.serviceUsed"],
  ["tokenswitch_provider_bundle_in_use", "operationError.failed"],
  ["tokenswitch_provider_account_binding_in_use", "operationError.bindingUsed"],
  ["tokenswitch_share_binding_immutable", "operationError.bindingImmutable"],
  ["tokenswitch_account_in_use", "operationError.accountUsed"],
  ["tokenswitch_account_identity_in_use", "operationError.accountIdentityUsed"],
  ["tokenswitch_codex_workspace_in_use", "operationError.workspaceUsed"],
  ["tokenswitch_share_must_be_paused", "operationError.pauseShare"],
  ["tokenswitch_subscription_identity_conflict", "operationError.identityUsed"],
  ["tokenswitch_share_binding_integrity_failed", "operationError.binding"],
  ["tokenswitch_share_oauth_managed_auth_required", "operationError.selectAccount"],
  ["tokenswitch_provider_account_binding_mismatch", "operationError.accountMismatch"],
  ["tokenswitch_provider_account_identity_stale", "operationError.stale"],
  ["tokenswitch_subscription_identity_unverified", "operationError.unverified"],
  ["share_subdomain_invalid", "share.validation.invalidShareSlug"],
  ["SHARE_SUBDOMAIN_CONFLICT", "operationError.taken"],
  ["client_tunnel_subdomain_conflict", "operationError.taken"],
  ["client_restart_in_progress", "operationError.restarting"],
  ["client_update_in_progress", "operationError.updating"],
  ["SHARE_SUBDOMAIN_HAS_TENANTS", "providerBundle.shareAddressRented"],
  ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_REJECTED", "providerBundle.filterRejected"],
  ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_UNAVAILABLE", "providerBundle.filterUnavailable"],
  ["SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED", "providerBundle.filterUpgrade"],
  ["share_market_contract_settings_protected", "providerBundle.filterRented"],
  ["share_model_filter_sync_pending", "providerBundle.filterPending"],
  ["workspace_leased", "lease.locked"],
  ["unlist_first", "lease.unlistFirst"],
  ["tenant_session_required", "lease.routerHelp"],
  ["lease_ended", "lease.endedHelp"],
  ["BACKUP_PASSWORD_LENGTH", "operationError.backupPasswordLength"],
  ...[
    "BACKUP_NOT_A_BACKUP", "BACKUP_PASSWORD_OR_DAMAGED", "BACKUP_INCOMPLETE",
    "BACKUP_VERSION_NEWER", "BACKUP_NO_SPACE", "BACKUP_REJECTED", "BACKUP_CONTENT_INVALID",
    "BACKUP_TOO_MANY_FILES", "BACKUP_OTHER_KEY", "BACKUP_KEY_MISSING", "BACKUP_DOWNLOAD_BUSY",
    "BACKUP_IMPORT_BUSY", "BACKUP_IMPORT_GONE", "BACKUP_TOO_LARGE_FOR_WEB",
    "BACKUP_ORIGINAL_NOT_STOPPED", "BACKUP_BUSY",
    "BACKUP_CLIENT_RENTED", "BACKUP_CLIENT_LISTED", "BACKUP_SHARES_RENTED",
  ].map((code): [string, string] => [code, `settings.backupManager.errors.${code}`]),
]);

// Keep a vendor error scoped to the management operation, even if an
// intermediary delivers the original 401 with a structured provider code.
const providerCodes = new Set([
  "provider_reauthorization_required",
  "provider_oauth_flow_expired",
  "provider_oauth_state_mismatch",
  "provider_oauth_code_invalid",
  "provider_oauth_code_rejected",
  "provider_oauth_account_missing",
  "provider_access_denied",
  "provider_rate_limited",
  "provider_upstream_unavailable",
]);

export async function isProviderUnauthorized(response: Response, path: string) {
  if (response.status !== 401 || !(path.startsWith("/web-api/invoke/") || path.startsWith("/api/accounts/"))) {
    return false;
  }
  const body = await response.clone().json().catch(() => null);
  return providerCodes.has(body?.code ?? body?.error?.code);
}

export function requiresProviderReauthorization(error: unknown): boolean {
  return (error as { code?: unknown } | null)?.code === "provider_reauthorization_required";
}

export class HttpResponseError extends Error {
  public readonly detail: string;
  public readonly code?: string;
  public readonly details?: unknown;
  public readonly retryable?: boolean;
  constructor(
    message: string,
    public readonly status: number,
    metadata: { detail?: string; code?: string; details?: unknown; retryable?: boolean } = {},
  ) {
    super(message);
    this.name = "HttpResponseError";
    this.detail = metadata.detail ?? message;
    this.code = metadata.code;
    this.details = metadata.details;
    this.retryable = metadata.retryable;
  }
}

// These codes cover more than one cause. Keep the server's explanation when safe.
const includeDetail = new Set([
  "provider_reauthorization_mismatch", "provider_oauth_flow_expired",
  "provider_oauth_code_rejected", "provider_upstream_unavailable",
  "tokenswitch_share_binding_integrity_failed", "tokenswitch_codex_workspace_in_use",
  "SHARE_SUBDOMAIN_HAS_TENANTS", "BACKUP_PASSWORD_LENGTH",
  "workspace_leased", "BACKUP_BUSY", "BACKUP_NO_SPACE", "BACKUP_VERSION_NEWER", "BACKUP_PASSWORD_OR_DAMAGED",
  "BACKUP_REJECTED", "BACKUP_CONTENT_INVALID", "BACKUP_CLIENT_RENTED", "BACKUP_SHARES_RENTED",
]);

export function withErrorDetail(message: string, raw: string, emptyMessage = message) {
  const detail = safeErrorDetail(raw);
  if (detail) return detail === message ? message : i18n.t("operationError.detail", { message, detail });
  return sensitiveErrorDetail(raw) ? i18n.t("operationError.hidden", { message }) : emptyMessage;
}

export function isShareRevisionConflict({ code, detail, details }: Pick<HttpResponseError, "code" | "detail" | "details">) {
  if (code === "tokenswitch_provider_bundle_share_conflict") {
    return (details as { reason?: string } | null)?.reason === "share_changed";
  }
  if (code === "tokenswitch_share_revision_conflict") {
    return !/^(cannot apply expectedConfigRevision|The Router has a newer private version|Imported Share changed)/.test(detail);
  }
  return code === "tokenswitch_share_user_grant_revision_conflict";
}

function workspaceMessage(code: string | undefined, details: unknown, raw: string) {
  const key = code && workspaceMessages.get(code);
  if (!key) return;
  const info = details as { serviceName?: unknown; reason?: string; kind?: string } | null;
  if (code === "account_import_invalid") {
    if (info?.kind === "no_credentials") return i18n.t("operationError.noCredentials");
    const reason = typeof info?.reason === "string" && info.reason.trim() ? info.reason : raw;
    return withErrorDetail(i18n.t("operationError.importFailed"), reason, i18n.t(key));
  }
  if (code === "provider_upstream_unavailable" && info?.reason === "account_missing") {
    return i18n.t("operationError.accountMissingAfterLogin");
  }
  if (code === "tokenswitch_provider_bundle_in_use") {
    switch (info?.reason) {
      case "in_flight": return i18n.t("operationError.requestsRunning");
      case "settlement_pending": return i18n.t("operationError.settlement");
      case "share_changed": return i18n.t("operationError.revision");
      case "multiple_services": return i18n.t("operationError.multipleServices");
      case "referenced": return i18n.t("operationError.serviceUsed");
      default: return;
    }
  }
  if (code === "tokenswitch_provider_bundle_share_conflict" || code === "tokenswitch_share_revision_conflict") {
    return isShareRevisionConflict({ code, detail: raw, details }) ? i18n.t("operationError.revision") : undefined;
  }
  // The Router also uses this code when the Client has no tunnel or the namespace is wrong.
  if (code === "SHARE_SUBDOMAIN_CONFLICT" && raw &&
      !/already (?:used|in use|assigned|claimed|reserved|owns)/i.test(raw)) return;
  if (code === "tokenswitch_provider_revision_conflict" && raw.startsWith("expectedRevision is required")) return;
  if (code === "quota_revision_conflict" && raw === "The initialization operation has a different payload") return;
  if (code === "tokenswitch_provider_account_identity_stale" && raw.includes("binding is missing or stale")) {
    return i18n.t("operationError.selectAccount");
  }
  if (code === "tokenswitch_subscription_identity_conflict" && typeof info?.serviceName === "string") {
    const name = safeErrorDetail(info.serviceName);
    if (name) return i18n.t("operationError.identityNamed", { name });
  }
  if (code === "tokenswitch_share_binding_integrity_failed") {
    switch (info?.reason) {
      case "account_missing": return i18n.t("operationError.missingAccount");
      case "account_binding": return i18n.t("operationError.selectAccount");
      case "provider_missing": return i18n.t("operationError.serviceGone");
      case "share_missing": return i18n.t("operationError.shareGone");
      case "no_enabled_apps": return i18n.t("providerBundle.sharePreflight.no_enabled_apps");
    }
  }
  const message = i18n.t(key);
  return includeDetail.has(code) && raw !== code ? withErrorDetail(message, raw) : message;
}

function fallbackMessage(status: number, raw: string) {
  const message = i18n.t(status === 403 ? "operationError.forbidden"
    : status === 404 ? "operationError.missing"
    : status === 429 ? "operationError.busy"
    : status >= 500 ? "operationError.server" : "operationError.failed");
  return withErrorDetail(message, raw, [502, 503, 504].includes(status) ? i18n.t("operationError.offline") : message);
}

export function httpResponseError(data: unknown, status: number): HttpResponseError {
  const body = data && typeof data === "object" ? data as Record<string, unknown> : {};
  const nested = body.error && typeof body.error === "object" ? body.error as Record<string, unknown> : body;
  const detail = [data, body.error, nested.message, body.message].find(
    (value): value is string => typeof value === "string" && !!value.trim(),
  ) ?? "";
  const code = typeof nested.code === "string" ? nested.code : typeof body.code === "string" ? body.code : undefined;
  const details = nested.details ?? body.details;
  return new HttpResponseError(workspaceMessage(code, details, detail) ?? fallbackMessage(status, detail), status, {
    code, detail, details,
    retryable: typeof nested.retryable === "boolean" ? nested.retryable : undefined,
  });
}

export async function responseError(response: Response) {
  const text = await response.text().catch(() => "");
  let data: unknown = text;
  try { data = JSON.parse(text); } catch { /* Plain text or an empty gateway response. */ }
  return httpResponseError(data, response.status);
}

// Keep transport failures distinguishable for backup retries and uncertain saves.
export async function clientFetch(input: RequestInfo | URL, init?: RequestInit) {
  try {
    return await fetch(input, init);
  } catch (error) {
    if (init?.signal?.aborted || (error as { name?: string } | null)?.name === "AbortError") throw error;
    throw new TypeError(i18n.t("operationError.offline"));
  }
}
