import { errorDetail, safeErrorDetail } from "@/utils/errorUtils";
import i18n from "i18next";
import { HttpResponseError, withErrorDetail, workspaceMessages } from "./providerErrors";
import type { ProviderMeta } from "@/types";
import type { CodeBuddySite, ManagedAuthAccount } from "@/lib/api/auth";

export function managedAuthAccountLabel(
  account: Pick<ManagedAuthAccount, "id" | "displayName" | "email" | "login">,
): string {
  return account.displayName?.trim() || account.email?.trim() ||
    account.login?.trim() || account.id;
}

export interface ManagedAccountIdentity {
  accountId: string;
  authIdentityGeneration: number;
}

export interface BuddyReauthorizationOptions extends ManagedAccountIdentity {
  codeBuddySite: CodeBuddySite;
}

export function buddyReauthorizationOptions(
  account: ManagedAuthAccount,
): BuddyReauthorizationOptions | null {
  const { provider, id, authIdentityGeneration, buddy } = account;
  const site = buddy?.site;
  if (
    (provider !== "codebuddy_oauth" && provider !== "workbuddy_oauth") ||
    (site !== "cn" && site !== "intl") ||
    !id?.trim() ||
    !Number.isSafeInteger(authIdentityGeneration) ||
    authIdentityGeneration < 0
  ) return null;
  return { codeBuddySite: site, accountId: id, authIdentityGeneration };
}

export function normalizeManagedAuthProvider(authProvider: string): string {
  return authProvider === "gemini_cli" ? "google_gemini_oauth" : authProvider;
}

export function managedAuthProvidersMatch(
  left: string | null | undefined,
  right: string | null | undefined,
): boolean {
  if (!left || !right) return false;
  return (
    normalizeManagedAuthProvider(left) === normalizeManagedAuthProvider(right)
  );
}

export function isManagedAccountBindingSource(
  source: string | null | undefined,
): boolean {
  return (
    source === "managed_account" ||
    source === "account" ||
    source === "account_store"
  );
}

export function resolveManagedAccountId(
  meta: ProviderMeta | undefined,
  authProvider: string,
): string | null {
  const binding = meta?.authBinding;

  if (
    binding &&
    isManagedAccountBindingSource(binding.source) &&
    managedAuthProvidersMatch(binding.authProvider, authProvider)
  ) {
    return binding.accountId ?? null;
  }

  if (authProvider === "github_copilot") {
    return meta?.githubAccountId ?? null;
  }

  return null;
}

export function resolveManagedAccountIdentity(
  meta: ProviderMeta | undefined,
  authProvider: string,
): ManagedAccountIdentity | null {
  const binding = meta?.authBinding;
  if (
    !binding ||
    !isManagedAccountBindingSource(binding.source) ||
    !managedAuthProvidersMatch(binding.authProvider, authProvider) ||
    !binding.accountId ||
    !Number.isSafeInteger(binding.authIdentityGeneration) ||
    (binding.authIdentityGeneration ?? -1) < 0
  ) {
    return null;
  }

  return {
    accountId: binding.accountId,
    authIdentityGeneration: binding.authIdentityGeneration!,
  };
}

export function repairError(error: unknown, account: ManagedAuthAccount) {
  const { code } = (error ?? {}) as { code?: string };
  if (code === "provider_reauthorization_mismatch" || code === "provider_oauth_flow_expired") {
    const message = code === "provider_reauthorization_mismatch"
      ? i18n.t("accountRepair.mismatch", { account: managedAuthAccountLabel(account) })
      : i18n.t("accountRepair.expired");
    return error instanceof HttpResponseError ? withErrorDetail(message, error.detail) : message;
  }
  const translation = code && workspaceMessages.get(code);
  if (translation && !(error instanceof HttpResponseError)) return i18n.t(translation);

  const reason = errorDetail(error).trim();
  if (!code) {
    if (/\bcancell?ed\b/i.test(reason)) return i18n.t("accountRepair.cancelled");
    if (/\b(expired|already submitted|login session not found)\b/i.test(reason)) {
      return i18n.t("accountRepair.expired");
    }
  }
  if (error instanceof HttpResponseError) return error.message;
  const safe = safeErrorDetail(reason);
  return safe ? i18n.t("accountRepair.failedWithReason", { reason: safe }) : i18n.t("accountRepair.failed");
}
