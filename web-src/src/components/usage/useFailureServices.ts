import { useWorkspaceScope } from "@/lib/workspaceScope";
import { useContext } from "react";
import { OpenAccountService } from "@/components/providers/forms/useAccountRemoval";
import { useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { isArchivedFamily } from "@/server/providerRegistry";
import { isRetiredBundle } from "@/server/providers/bundles/bundleCard";
import { useSharesQuery } from "@/lib/query/share";
import type { UsageApp } from "@/types/usage";

export function useFailureServices() {
  const edit = useContext(OpenAccountService);
  const bundles = useProviderBundlesQuery().data;
  const shares = useSharesQuery().data;

  function serviceFor({ bundleId, shareId, app }: { bundleId?: string; shareId?: string; app?: UsageApp }) {
    if (shareId) {
      const bindings = shares?.find(item => item.id === shareId)?.bindings;
      const ids = Object.values(bindings ?? {});
      bundleId = (app && bindings?.[app]) || bundles?.find(item => ids.includes(item.id))?.id;
    }
    const bundle = bundles?.find(item => item.id === bundleId);
    return bundle && !isArchivedFamily(bundle.familyId) && !isRetiredBundle(bundle) ? bundle : undefined;
  }

  const { role, commands } = useWorkspaceScope();
  function canEditTools(shareId?: string | null, email?: string | null) {
    const share = shares?.find(s => s.id === shareId);
    const grant = email && share?.userGrants?.[email];
    return role !== "tenant" && (!commands || commands.has("save_provider_bundle_share"))
      && !!share && !!email && (!grant || grant.manager !== "routerShareMarket" && !grant.role.startsWith("token_market"));
  }
  return { edit, serviceFor, canEditTools };
}
