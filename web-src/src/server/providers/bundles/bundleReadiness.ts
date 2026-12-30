import type { CoreProviderApp } from "@/server/providerRegistry";
import {
  bundleValidationIssues,
  type BundleValidationIssue,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";

export type BundleGap = "account" | "endpoint" | "credential" | "model" | "invalid";

export interface SurfaceReadiness {
  app: CoreProviderApp;
  enabled: boolean;
  gap: BundleGap | null;
  ownGap: BundleGap | null;
  issue?: BundleValidationIssue;
}
export interface BundleReadiness {
  surfaces: SurfaceReadiness[];
  connection: BundleGap | null;
  surfaceGaps: number;
  ready: boolean;
}

const connectionFields = new Set([
  "account",
  "credential",
  "surfaceSecret",
  "awsRegion",
  "endpoint",
]);

function gapFor(draft: ProviderBundleEditorDraft, issue?: BundleValidationIssue): BundleGap | null {
  if (!issue) return null;
  switch (issue.code) {
    case "accountRequired":
      return "account";
    case "credentialRequired":
    case "usageKeyIncomplete":
    case "surfaceCredentialRequired":
    case "sharedCredentialRequired":
    case "sharedCredentialReenter":
      return "credential";
    case "upstreamModelRequired":
    case "surfaceUpstreamModelRequired":
      return "model";
    case "sharedEndpointInvalid":
    case "endpointInvalid": {
      const value = issue.surface
        ? draft.surfaces.find((s) => s.app === issue.surface)?.endpoint
        : (draft.shared ?? draft).endpoint;
      return value?.trim() ? "invalid" : "endpoint";
    }
    default:
      return "invalid";
  }
}

// The same ordered checks drive the status strip, navigation and save. Keep
// disabled interfaces quiet unless they contain invalid retained settings.
export function bundleReadiness(
  draft: ProviderBundleEditorDraft,
  issues: BundleValidationIssue[] = [...bundleValidationIssues(draft)],
): BundleReadiness {
  const connection = issues.find((issue) => !issue.surface && connectionFields.has(issue.field));
  const shared = issues.find(
    (issue) => !issue.surface && ["upstreamModel", "modelPolicy", "modelScope"].includes(issue.field),
  );
  const surfaces = draft.surfaces.map(({ app, enabled }) => {
    const own = issues.find((issue) => issue.surface === app) ?? (enabled ? shared : undefined);
    const issue = (enabled && connection) || own;
    return { app, enabled, issue, gap: gapFor(draft, issue), ownGap: gapFor(draft, own) };
  });
  return {
    surfaces,
    connection: gapFor(draft, connection),
    ready: !issues.length,
    surfaceGaps: surfaces.filter((item) => item.ownGap).length,
  };
}
