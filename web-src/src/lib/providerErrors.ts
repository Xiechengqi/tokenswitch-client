export const workspaceMessages = new Map([
  ["provider_reauthorization_required", "buddyAuth.required"],
  ["provider_reauthorization_mismatch", "buddyAuth.mismatch"],
  ["provider_oauth_flow_expired", "buddyAuth.expired"],
  ["provider_access_denied", "buddyAuth.accessDenied"],
  ["provider_rate_limited", "buddyAuth.rateLimited"],
  ["provider_upstream_unavailable", "buddyAuth.unavailable"],
  ["workspace_leased", "lease.locked"],
  ["unlist_first", "lease.unlistFirst"],
  ["tenant_session_required", "lease.routerHelp"],
  ["lease_ended", "lease.endedHelp"],
  ...[
    "BACKUP_NOT_A_BACKUP", "BACKUP_PASSWORD_OR_DAMAGED", "BACKUP_INCOMPLETE",
    "BACKUP_VERSION_NEWER", "BACKUP_NO_SPACE", "BACKUP_REJECTED", "BACKUP_CONTENT_INVALID",
    "BACKUP_TOO_MANY_FILES", "BACKUP_OTHER_KEY", "BACKUP_KEY_MISSING", "BACKUP_DOWNLOAD_BUSY",
    "BACKUP_IMPORT_BUSY", "BACKUP_IMPORT_GONE", "BACKUP_TOO_LARGE_FOR_WEB",
    "BACKUP_ORIGINAL_NOT_STOPPED", "BACKUP_BUSY", "BACKUP_PASSWORD_LENGTH",
    "BACKUP_CLIENT_RENTED", "BACKUP_CLIENT_LISTED", "BACKUP_SHARES_RENTED",
  ].map((code): [string, string] => [code, `settings.backupManager.errors.${code}`]),
]);

// Keep a vendor error scoped to the management operation, even if an
// intermediary delivers the original 401 with a structured provider code.
const providerCodes = new Set([
  "provider_reauthorization_required",
  "provider_oauth_flow_expired",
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
