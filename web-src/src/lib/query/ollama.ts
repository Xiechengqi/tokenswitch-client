import { type QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import {
  providersApi,
  type OllamaCloudSnapshot,
  type ProviderResource,
} from "@/lib/api/providers";

export const ollamaCloudKeys = {
  all: ["ollamaCloud", "accountUsage"] as const,
  snapshot: (resource: ProviderResource) =>
    [
      ...ollamaCloudKeys.all,
      resource.app,
      resource.provider.id,
      resource.revision,
    ] as const,
};

export function isOllamaCloudSnapshotForResource(
  snapshot: OllamaCloudSnapshot,
  resource: ProviderResource,
): boolean {
  return (
    snapshot.providerKey.app === resource.app &&
    snapshot.providerKey.providerId === resource.provider.id &&
    snapshot.providerRevision === resource.revision
  );
}

export function assertOllamaSnapshotScope(
  snapshot: OllamaCloudSnapshot,
  resource: ProviderResource,
  client: QueryClient,
): OllamaCloudSnapshot {
  if (!isOllamaCloudSnapshotForResource(snapshot, resource)) {
    // An upstream device disconnect can advance the Bundle revision during this GET.
    if (
      snapshot.providerKey.app === resource.app &&
      snapshot.providerKey.providerId === resource.provider.id &&
      snapshot.providerRevision > resource.revision
    ) {
      void client.invalidateQueries({ queryKey: ["provider-bundles"] });
    }
    throw new Error("Provider changed while reading its Ollama account usage");
  }
  return snapshot;
}

export function useOllamaQuota(resource: ProviderResource, enabled = true) {
  const client = useQueryClient();
  return useQuery<OllamaCloudSnapshot>({
    queryKey: ollamaCloudKeys.snapshot(resource),
    queryFn: async () =>
      assertOllamaSnapshotScope(
        await providersApi.getProviderAccountUsage(
          resource.app,
          resource.provider.id,
        ),
        resource,
        client,
      ),
    enabled,
    staleTime: 5 * 60_000,
    gcTime: 0,
    refetchOnWindowFocus: false,
    retry: false,
  });
}

export function useRefreshOllamaQuota(resource: ProviderResource) {
  const queryClient = useQueryClient();
  const queryKey = ollamaCloudKeys.snapshot(resource);

  return useMutation<OllamaCloudSnapshot>({
    mutationKey: [...queryKey, "force-refresh"],
    gcTime: 0,
    mutationFn: async () =>
      assertOllamaSnapshotScope(
        await providersApi.refreshProviderAccountUsage(
          resource.app,
          resource.provider.id,
        ),
        resource,
        queryClient,
      ),
    onSuccess: (snapshot) => {
      queryClient.setQueryData(queryKey, snapshot);
    },
  });
}
