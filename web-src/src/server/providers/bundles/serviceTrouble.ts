import type { ProviderBundleView } from "@/lib/api/providers";
import { isArchivedFamily } from "@/server/providerRegistry";
import type { ProviderHealth } from "@/types/proxy";
import type { ProviderBundleUsage } from "@/types/usage";
import { isRetiredBundle, providerBundlePrimaryResource, providerBundleTestResource } from "./bundleCard";

export function healthTarget(bundle: ProviderBundleView) {
  const resource = providerBundleTestResource(bundle) ?? providerBundlePrimaryResource(bundle);
  return { resource, app: resource?.app ?? bundle.testApp, id: resource?.provider.id ?? bundle.id };
}

export function failedProbe(health?: ProviderHealth) {
  return health?.status === "unhealthy" && !health.confirmation_pending && health.probe_support !== "unsupported";
}

export function serviceTrouble(
  bundle: ProviderBundleView,
  requiresLogin = false,
  usage?: ProviderBundleUsage,
  health?: ProviderHealth,
) {
  const excluded = isRetiredBundle(bundle) || isArchivedFamily(bundle.familyId);
  const expired = !excluded && requiresLogin;
  const failing = excluded || expired ? [] : (usage?.surfaces ?? []).filter(
    row => row.failing && bundle.enabledApps.includes(row.app),
  );
  return { expired, failing, troubled: expired || failing.length > 0 || (!excluded && failedProbe(health)) };
}
