import type { TFunction } from "i18next";
import type { ProviderResource } from "@/lib/api/providers";
import { profileById } from "@/server/providerRegistry";
import { profileAllowsEndpointEditing } from "@/server/providers/editor/providerDraft";
import type { ProbeFailureReason, ProviderHealth } from "@/types/proxy";

// Immediate model and connectivity results carry only the original category.
const checkCategories: Record<string, ProbeFailureReason> = {
  auth: "auth", timeout: "timeout", network: "network", upstream: "upstream",
  rateLimit: "rate_limit", quotaBlocked: "quota", quotaExceeded: "quota",
  upstream_response_error: "upstream", upstream_response_rate_limit: "rate_limit",
  upstream_response_auth: "auth", upstream_response_quota: "quota",
  upstream_response_invalid: "response",
  modelNotFound: "model", streamIncomplete: "incomplete",
  protocol: "rejected", invalidConfig: "rejected", invalidRequest: "rejected",
  missingCredential: "local", account_requires_relogin: "local",
};

export function checkReason(category?: string | null) {
  return checkCategories[category ?? ""] ?? "unknown";
}

function reasonOf(health: ProviderHealth) {
  return health.failure_reason ?? checkReason(health.error_category);
}

export function healthReason(health: ProviderHealth, t: TFunction) {
  return health.status === "unhealthy" ? t(`usage.serviceFailure.${reasonOf(health)}`) : "";
}

export function healthAdvice(health: ProviderHealth, resource: ProviderResource, t: TFunction) {
  return serviceAdvice(reasonOf(health), resource, t);
}

export function serviceAdvice(
  reason: ProbeFailureReason,
  { profileId, provider }: { profileId?: string | null; provider?: ProviderResource["provider"] },
  t: TFunction,
) {
  const profile = profileId && profileById(profileId);
  if (reason === "auth" || reason === "local") {
    const managed = provider?.meta?.authBinding?.accountId
      || (profile && profile.credentialPolicy.mode === "managed_account")
      || (!provider && !profile && reason === "local");
    return t(managed ? "health.advice.account" : "health.advice.key");
  }
  if (reason === "response" && profile && profileAllowsEndpointEditing(profile)) {
    return t("health.advice.responseAddress");
  }
  if (reason === "network" && profile && profileAllowsEndpointEditing(profile)) {
    return t("health.advice.address");
  }
  return t(`health.advice.${reason}`);
}

export function healthDetails(health: ProviderHealth, t: TFunction) {
  return [
    health.checked_at && t("health.checkedAt", { value: new Date(Number(health.checked_at)).toLocaleString() }),
    health.model && t("health.model", { value: health.model }),
    health.status_code != null && t("health.statusCode", { value: health.status_code }),
    health.latency_ms != null && t("health.latency", { value: health.latency_ms }),
  ].filter(Boolean);
}
