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
