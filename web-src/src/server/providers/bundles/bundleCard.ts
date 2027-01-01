import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView, ProviderResource } from "@/lib/api/providers";
import { managedAuthAccountLabel, managedAuthProvidersMatch } from "@/lib/authBinding";
import {
  clientCoverageFor,
  type ClientCoverage,
} from "@/lib/agentClients";
import { modelPoliciesForSurface, normalizeRequestFilter, type ProviderBundleEditorDraft } from "./bundleDraft";
import { familyById, profileById } from "@/server/providerRegistry";

export function isRetiredCursorBundle(bundle: ProviderBundleView): boolean {
  return bundle.familyId === "family.cursor_oauth" || bundle.familyId === "family.cursor_api_key";
}

export function isRetiredBundle(bundle: ProviderBundleView): boolean {
  return isRetiredCursorBundle(bundle) || ["family.antigravity_cli", "family.antigravity_oauth", "family.google_oauth"].includes(bundle.familyId);
}

const DEFAULT_API_URLS: Partial<Record<string, string>> = {
  "codex.openai_api_key": "https://api.openai.com",
  "gemini.google_api_key": "https://generativelanguage.googleapis.com",
};

export interface ProviderBundleDisplayTarget {
  kind: "oauth_account" | "api_key_account" | "api_url";
  value: string | null;
  subscriptionLevel?: string | null;
}

export function providerBundlePrimaryResource(
  bundle: ProviderBundleView,
): ProviderResource | undefined {
  const family = familyById(bundle.familyId);
  const credentialApp = family
    ? profileById(family.credentialProfileId)?.app
    : undefined;
  if (credentialApp) return bundle.surfaces[credentialApp];

  for (const app of [...bundle.enabledApps, ...bundle.supportedApps]) {
    const resource = bundle.surfaces[app];
    if (resource) return resource;
  }
  return undefined;
}

export function providerBundleTestResource(
  bundle: ProviderBundleView,
): ProviderResource | undefined {
  if (!bundle.enabledApps.includes(bundle.testApp)) return undefined;
  return bundle.surfaces[bundle.testApp];
}

function endpointFromResource(resource: ProviderResource): string | null {
  const endpoint = resource.runtime?.endpoint.trim();
  if (endpoint) return endpoint;
  return resource.profileId
    ? (DEFAULT_API_URLS[resource.profileId] ?? null)
    : null;
}

function accountForResource(
  resource: ProviderResource,
  accounts: ManagedAuthAccount[],
): ManagedAuthAccount | undefined {
  const binding = resource.provider.meta?.authBinding;
  if (!binding?.accountId) return undefined;
  return accounts.find(
    (account) =>
      account.id === binding.accountId &&
      (!binding.authProvider ||
        managedAuthProvidersMatch(account.provider, binding.authProvider)),
  );
}

/** Removal checks every stored surface, including bindings too old to repair. */
export function servicesUsingAccounts(bundles: ProviderBundleView[], accounts: ManagedAuthAccount[]) {
  return bundles.filter(bundle => Object.values(bundle.surfaces).some(
    resource => resource && accountForResource(resource, accounts),
  ));
}

// A multi-App share checks the common credential source before the
// subscription check. Resolve an otherwise generic refusal from the saved binding.
export function accountPreflightIssue(bundle: ProviderBundleView, accounts?: ManagedAuthAccount[]) {
  const resource = providerBundlePrimaryResource(bundle);
  if (!resource?.profileId || profileById(resource.profileId)?.credentialPolicy.mode !== "managed_account") return;
  const binding = resource.provider.meta?.authBinding;
  if (!binding?.accountId || !accounts) return "operationError.selectAccount";
  const account = accountForResource(resource, accounts);
  if (!account) return "operationError.missingAccount";
  if (binding.authIdentityGeneration !== account.authIdentityGeneration) return "operationError.stale";
}

/** Only an enabled, persisted binding to the same identity may be repaired. */
export function savedManagedAccount(
  bundle: ProviderBundleView | undefined,
  accounts: ManagedAuthAccount[],
): ManagedAuthAccount | undefined {
  if (!bundle) return;
  for (const app of bundle.enabledApps) {
    const resource = bundle.surfaces[app];
    if (!resource) continue;
    const binding = resource.provider.meta?.authBinding;
    const account = accountForResource(resource, accounts);
    if (account && managedAuthProvidersMatch(account.provider, resource.providerType) &&
      Number.isSafeInteger(account.authIdentityGeneration) &&
      binding?.authIdentityGeneration === account.authIdentityGeneration) return account;
  }
}

export function providerBundleDisplayTarget(
  bundle: ProviderBundleView,
  accounts: ManagedAuthAccount[],
): ProviderBundleDisplayTarget {
  const resource = providerBundlePrimaryResource(bundle);
  if (!resource) return { kind: "api_url", value: null };

  const profile = resource.profileId
    ? profileById(resource.profileId)
    : undefined;
  const binding = resource.provider.meta?.authBinding;
  if (
    profile?.credentialPolicy.mode === "managed_account" ||
    binding?.accountId
  ) {
    const account = accountForResource(resource, accounts);
    return {
      kind: "oauth_account",
      value:
        (account ? managedAuthAccountLabel(account) : null) ||
        binding?.accountId?.trim() ||
        null,
      subscriptionLevel: account?.subscriptionLevel?.trim() || null,
    };
  }

  if (resource.cursorAccount) {
    return {
      kind: "api_key_account",
      value:
        resource.cursorAccount.label?.trim() ||
        resource.cursorAccount.email?.trim() ||
        resource.cursorAccount.name?.trim() ||
        resource.cursorAccount.credentialName?.trim() ||
        null,
      subscriptionLevel:
        resource.cursorAccount.subscriptionLevel?.trim() || null,
    };
  }

  const candidates = [
    resource,
    ...bundle.enabledApps
      .map((app) => bundle.surfaces[app])
      .filter((candidate): candidate is ProviderResource => Boolean(candidate)),
  ];
  const endpoint = candidates
    .filter(
      (candidate, index) =>
        candidates.findIndex((item) => item.app === candidate.app) === index,
    )
    .map(endpointFromResource)
    .find((value): value is string => Boolean(value));
  return { kind: "api_url", value: endpoint ?? null };
}

/** Disabled surfaces remain stored so their settings can be restored. */
export function bundleClientCoverage(bundle: ProviderBundleView, accounts: ManagedAuthAccount[] = []): ClientCoverage[] {
  return bundle.enabledApps.flatMap((app) => {
    const resource = bundle.surfaces[app];
    if (!resource || resource.app !== app) return [];
    return [clientCoverageFor({
      app, familyId: bundle.familyId, profileId: resource.profileId,
      providerType: resource.providerTypeId,
      site: accountForResource(resource, accounts)?.buddy?.site,
    })];
  });
}

export function draftClientCoverage(draft: ProviderBundleEditorDraft, account?: ManagedAuthAccount): ClientCoverage[] {
  return draft.surfaces.filter((surface) => surface.enabled).map((surface) => {
    const profile = profileById(surface.profileId);
    const allowed = modelPoliciesForSurface(surface);
    const shared = draft.modelPolicyScope === "global" && allowed.includes("passthrough");
    const mode = shared && allowed.length > 1 ? draft.modelPolicy : surface.modelPolicy;
    const filter = normalizeRequestFilter(shared ? draft.requestFilter : surface.requestFilter);
    return clientCoverageFor({
      familyId: draft.familyId,
      app: surface.app,
      profileId: surface.profileId,
      providerType: profile?.compatibilityProviderType,
      site: account?.buddy?.site,
      restriction: mode === "single" ? "fixed" : filter?.mode,
    });
  });
}
