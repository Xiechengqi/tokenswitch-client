import type { ProviderBundleView, ProviderResource } from "@/lib/api/providers";
import { providerResourceSupportsOperation } from "@/server/providerOperations";
import { canTestLinkProvider, canTestModelProvider } from "@/utils/providerMetaUtils";

export function supportsConnectivity(resource: ProviderResource): boolean {
  return (
    providerResourceSupportsOperation(resource, "connectivity") ??
    canTestLinkProvider(resource.provider, resource.app)
  );
}

export function supportsModelTest(resource: ProviderResource): boolean {
  return (
    providerResourceSupportsOperation(resource, "test") ??
    canTestModelProvider(resource.provider, resource.app)
  );
}

export function operationResource(
  bundle: ProviderBundleView,
  supports: (resource: ProviderResource) => boolean,
): ProviderResource | undefined {
  return bundle.enabledApps
    .map((app) => bundle.surfaces[app])
    .find((resource): resource is ProviderResource => Boolean(resource && supports(resource)));
}
