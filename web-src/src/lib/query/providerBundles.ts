import { useQuery } from "@tanstack/react-query";
import { providersApi } from "@/lib/api/providers";

export const providerBundleKeys = {
  all: ["provider-bundles"] as const,
};

export function useProviderBundlesQuery() {
  return useQuery({
    queryKey: providerBundleKeys.all,
    queryFn: providersApi.getBundles,
  });
}
