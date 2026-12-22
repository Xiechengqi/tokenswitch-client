import { SavedUpstreamModelInput } from "./SavedModelSelector";
import type { SavedModelScope } from "@/lib/api/providers";
import { BuddyUpstreamModelInput, type BuddyModelCatalogControl } from "./BuddyModelSelector";
import { DevinModelInput, type DevinModelCatalogControl } from "./DevinModelSelector";
import { OAuthUpstreamModelInput, type OAuthModelInputCatalog } from "./OAuthModelSelector";
import { ZenUpstreamModelInput, type ZenModelCatalogControl } from "./ZenModelSelector";
import type { ModelInputProps } from "./EditableModelInput";

export function UpstreamModelInput({ catalog, devinCatalog, zenCatalog, oauthCatalog, savedScopes, ...input }: ModelInputProps & {
  catalog?: BuddyModelCatalogControl;
  devinCatalog?: DevinModelCatalogControl;
  zenCatalog?: ZenModelCatalogControl;
  savedScopes?: SavedModelScope[];
  oauthCatalog?: OAuthModelInputCatalog;
}) {
  if (devinCatalog?.supported) return <DevinModelInput {...input} catalog={devinCatalog} />;
  if (oauthCatalog) return <OAuthUpstreamModelInput {...input} catalog={oauthCatalog} />;
  if (savedScopes) return <SavedUpstreamModelInput {...input} scopes={savedScopes} />;
  return zenCatalog?.supported
    ? <ZenUpstreamModelInput {...input} catalog={zenCatalog} />
    : <BuddyUpstreamModelInput {...input} catalog={catalog} />;
}
