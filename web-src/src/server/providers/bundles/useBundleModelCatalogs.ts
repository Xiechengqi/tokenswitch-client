import { useMemo } from "react";
import type { TFunction } from "i18next";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView, ProviderDraftSurfaceCheck, SavedModelScope } from "@/lib/api/providers";
import { normalizeManagedAuthProvider } from "@/lib/authBinding";
import { stableStringify } from "@/lib/stableStringify";
import { profileById, type CoreProviderApp, type ProviderFamilySpec } from "@/server/providerRegistry";
import { BUNDLE_TEST_APP_ORDER, editProviderBundleDraft, type ProviderBundleEditorDraft } from "./bundleDraft";
import { isSelectableBuddyModel, useBuddyModelCatalog } from "./BuddyModelSelector";
import { useDevinModelCatalog } from "./DevinModelSelector";
import { useOAuthModelMenu, type OAuthModelInputCatalog } from "./OAuthModelSelector";
import { useZenModelCatalog } from "./ZenModelSelector";

export function useBundleModelCatalogs(
  family: ProviderFamilySpec,
  draft: ProviderBundleEditorDraft,
  bundle: ProviderBundleView | undefined,
  managedAccounts: ManagedAuthAccount[] | undefined,
  active: boolean,
  checked: ProviderDraftSurfaceCheck[] = [],
) {
  const credentialProfile = profileById(family.credentialProfileId);
  const managedProviderType =
    credentialProfile?.credentialPolicy.mode === "managed_account"
      ? credentialProfile.credentialPolicy.accountProviderType
      : undefined;
  const usesSharedOAuthMenu = credentialProfile?.creationPolicy === "create_allowed" &&
    managedProviderType != null && !["devin_oauth", "codebuddy_oauth", "workbuddy_oauth",
      "deepseek_account", "gemini_cli", "antigravity_oauth", "agy_oauth", "cursor_oauth"].includes(managedProviderType);
  const savedBindingDraft = useMemo(
    () => bundle ? editProviderBundleDraft(bundle) : undefined,
    [bundle],
  );
  function savedModelScope(app: CoreProviderApp): SavedModelScope | null {
    const saved = savedBindingDraft;
    const resource = bundle?.surfaces[app];
    const binding = resource?.provider.meta?.authBinding;
    if (!saved || !resource?.runtime || !bundle?.enabledApps.includes(app) ||
      saved.id !== draft.id || saved.expectedRevision !== draft.expectedRevision ||
      saved.endpoint !== draft.endpoint || saved.awsRegion !== draft.awsRegion ||
      (binding?.accountId ?? "") !== draft.accountId ||
      binding?.authIdentityGeneration !== draft.accountGeneration ||
      Object.values(draft.secrets).some((secret) => secret.clear || secret.value)) return null;
    const original = saved.surfaces.find((surface) => surface.app === app);
    const current = draft.surfaces.find((surface) => surface.app === app);
    if (!current?.enabled || !original || current.endpoint !== original.endpoint ||
      current.profileId !== original.profileId || current.secret.clear || current.secret.value ||
      current.headers.some((header) => !header.configured || header.removed ||
        header.value || header.name !== header.originalName) ||
      stableStringify(original.customBinding) !== stableStringify(current.customBinding) ||
      stableStringify(original.driverOptions) !== stableStringify(current.driverOptions)) return null;
    return {
      app, providerId: resource.provider.id, providerRevision: resource.revision,
      runtimeFingerprint: resource.runtime.runtimeFingerprint,
    };
  }
  const catalogAccount = managedAccounts?.find((account) =>
    account.id === draft.accountId && managedProviderType &&
      normalizeManagedAuthProvider(account.provider) === normalizeManagedAuthProvider(managedProviderType),
  );
  const catalogGeneration = !managedAccounts || catalogAccount?.authIdentityGeneration === draft.accountGeneration
    ? draft.accountGeneration : undefined;
  const oauthModelMenu = useOAuthModelMenu(
    usesSharedOAuthMenu && active &&
    draft.accountId && catalogGeneration != null
      ? {
          familyId: family.familyId, accountId: draft.accountId, authIdentityGeneration: catalogGeneration,
          saved: BUNDLE_TEST_APP_ORDER.map(savedModelScope).filter((scope): scope is SavedModelScope => scope !== null),
        }
      : null,
  );
  function oauthCatalog(apps: readonly CoreProviderApp[], purpose: "fixed" | "test"): OAuthModelInputCatalog | undefined {
    return usesSharedOAuthMenu ? { control: oauthModelMenu, apps, purpose } : undefined;
  }
  const buddyCatalog = useBuddyModelCatalog(
    managedProviderType, draft.accountId,
    catalogAccount && !catalogAccount.requiresReauthorization ? catalogGeneration : undefined,
    active,
  );
  const zenCatalog = useZenModelCatalog(
    family.familyId,
    active,
  );
  const accounts = useMemo(
    () =>
      managedAccounts?.filter(
        (account) =>
          managedProviderType &&
          normalizeManagedAuthProvider(account.provider) ===
            normalizeManagedAuthProvider(managedProviderType),
      ) ?? [],
    [managedAccounts, managedProviderType],
  );
  const devinCatalog = useDevinModelCatalog(
    managedProviderType === "devin_oauth", draft.accountId, catalogGeneration,
    active,
  );
  function requestCandidates(apps: CoreProviderApp[]) {
    const buddyModels = (buddyCatalog.data?.stale ? [] : buddyCatalog.data?.models ?? []).filter(isSelectableBuddyModel);
    return [...buddyModels, ...(devinCatalog.data?.models ?? []),
      ...(zenCatalog.data?.models ?? []),
      ...apps.flatMap((app) => oauthModelMenu.data?.status === "ready" ? oauthModelMenu.data.apps[app]?.request ?? [] : []),
      ...checked.filter((result) => apps.includes(result.app)).flatMap((result) => result.models),
      ...(oauthModelMenu.data?.suggestions ?? [])].map((row) => row.id);
  }
  /** Models the unsaved connection listed for every one of these Apps. */
  function checkedModels(apps: CoreProviderApp[]) {
    const lists = apps.map((app) => checked.find((result) => result.app === app)?.models ?? []);
    const [first = [], ...rest] = lists;
    return first.filter((model) =>
      rest.every((list) => list.some((other) => other.upstreamModel === model.upstreamModel)));
  }
  /** Account Providers are checked by reading the account's own model list. */
  function accountCheck(t: TFunction) {
    if (!managedProviderType) return;
    const buddy = buddyCatalog.supported && buddyCatalog;
    const direct = buddy || (devinCatalog.supported && devinCatalog);
    if (direct) {
      const count = direct.data?.models.length ?? 0;
      return {
        fetching: direct.isFetching,
        refresh: direct.refresh,
        ok: !direct.error && !!direct.data && !direct.data.stale && count > 0,
        message: direct.error ? direct.error.message
          : direct.data && t(direct.data.stale ? "oauthModelMenu.stale" : "providerSetup.accountReady", { count }),
      };
    }
    if (!usesSharedOAuthMenu) return;
    const { data, error, isFetching, refresh } = oauthModelMenu;
    const count = new Set(draft.surfaces.filter((surface) => surface.enabled)
      .flatMap(({ app }) => data?.apps[app]?.fixed ?? []).map((row) => row.upstreamModel)).size;
    const ok = data?.status === "ready" && count > 0;
    return {
      fetching: isFetching, refresh, ok,
      message: error ? t("oauthModelMenu.unavailable")
        : data && (ok ? t("providerSetup.accountReady", { count })
          : t(data.status === "ready" ? "oauthModelMenu.noCandidate" : "oauthModelMenu." + data.status)),
    };
  }
  function requestSavedScopes(apps: CoreProviderApp[]) {
    return usesSharedOAuthMenu || buddyCatalog.supported || devinCatalog.supported || zenCatalog.supported ? []
      : apps.map(savedModelScope).filter((scope): scope is SavedModelScope => Boolean(scope));
  }
  function fixedSavedScopes(apps: CoreProviderApp[]) {
    if (!active || managedProviderType || usesSharedOAuthMenu || buddyCatalog.supported || devinCatalog.supported || zenCatalog.supported) return undefined;
    if (family.familyId === "family.custom_http" && checkedModels(apps).length) return [];
    const scopes = requestSavedScopes(apps);
    return scopes.length === apps.length ? scopes : [];
  }
  const requestLoading = buddyCatalog.isFetching || devinCatalog.isFetching || oauthModelMenu.isFetching;
  const requestFailed = !!(buddyCatalog.error || devinCatalog.error || oauthModelMenu.error ||
    (oauthModelMenu.data && oauthModelMenu.data.status !== "ready"));
  return { requestLoading, requestFailed, accounts, buddyCatalog, devinCatalog, zenCatalog, oauthCatalog, requestCandidates, requestSavedScopes, fixedSavedScopes,
    checkedModels, accountCheck };
}
