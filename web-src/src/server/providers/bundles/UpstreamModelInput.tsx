import type { SavedModelScope } from "@/lib/api/providers";
import { SavedUpstreamModelInput } from "./SavedModelSelector";
import { BuddyUpstreamModelInput, type BuddyModelCatalogControl } from "./BuddyModelSelector";
import { DevinModelInput, type DevinModelCatalogControl } from "./DevinModelSelector";
import { ZenUpstreamModelInput, type ZenModelCatalogControl } from "./ZenModelSelector";
import type { ModelInputProps } from "./EditableModelInput";

export function UpstreamModelInput({ catalog, devinCatalog, zenCatalog, savedScope, ...input }: ModelInputProps & {
  catalog?: BuddyModelCatalogControl;
  devinCatalog?: DevinModelCatalogControl;
  zenCatalog?: ZenModelCatalogControl;
  savedScope?: SavedModelScope | null;
}) {
  if (devinCatalog?.supported) return <DevinModelInput {...input} catalog={devinCatalog} />;
  if (savedScope !== undefined) return <SavedUpstreamModelInput {...input} scope={savedScope} />;
  return zenCatalog?.supported
    ? <ZenUpstreamModelInput {...input} catalog={zenCatalog} />
    : <BuddyUpstreamModelInput {...input} catalog={catalog} />;
}
