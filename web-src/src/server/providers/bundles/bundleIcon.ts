import presentation from "../../../../../assets/generated/provider-presentation.json";

/** Same frozen catalog as Router; an explicit icon never changes the provider category. */
export function resolveBundleIcon(familyId: string, icon?: string | null): string | undefined {
  const key = icon?.trim();
  const legacyPlaceholder = key === "custom" &&
    (familyId === "family.opencode_zen" || familyId === "family.devin_oauth");
  if (key && !legacyPlaceholder) return key;
  return (presentation.families as Record<string, { icon: string }>)[familyId]?.icon;
}
