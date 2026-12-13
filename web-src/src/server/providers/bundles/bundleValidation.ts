import type { CoreProviderApp } from "@/server/providerRegistry";
import { validateProviderBundleDraftIssue, type BundleValidationIssue } from "./bundleDraft";

export type { BundleValidationIssue };

export function firstBundleValidationIssue(
  draft: Parameters<typeof validateProviderBundleDraftIssue>[0],
): BundleValidationIssue | null {
  return validateProviderBundleDraftIssue(draft);
}

export function bundleValidationFieldId(
  issue: Pick<BundleValidationIssue, "field" | "surface" | "slot">,
): string {
  if (issue.field === "credential" && issue.slot)
    return "bundle-field-credential-" + issue.slot.replace(/[^a-zA-Z0-9_-]/g, "-");
  if (issue.field === "testModel") return "provider-bundle-test-model";
  if (issue.field === "surfaceTestModel") return `provider-bundle-${issue.surface}-test-model`;
  if (["timeoutSeconds", "streamFirstByteTimeoutSeconds", "streamIdleTimeoutSeconds"].includes(issue.field))
    return `provider-bundle-${issue.field}`;
  if (issue.surface) {
    return `bundle-field-${issue.field}-${issue.surface}`;
  }
  return `bundle-field-${issue.field}`;
}

export function matchesBundleValidationIssue(
  issue: BundleValidationIssue | null,
  field: BundleValidationIssue["field"],
  surface?: CoreProviderApp,
): boolean {
  return Boolean(issue && issue.field === field && (surface === undefined || issue.surface === surface));
}
