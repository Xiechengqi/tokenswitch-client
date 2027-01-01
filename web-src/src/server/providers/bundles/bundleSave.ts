import {
  providersApi,
  type ProviderBundleRebindPreview,
  type ProviderBundleView,
  type ProviderBundleWriteDraft,
} from "@/lib/api/providers";
import { HttpResponseError } from "@/lib/runtime";
import { stableStringify } from "@/lib/stableStringify";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { bundleMarketImpacts, type BundleMarketImpact, type SoldShare } from "./bundleMarketImpact";
import {
  editProviderBundleDraft,
  modelPolicySignature,
  requestFilterIssues,
  toProviderBundleWriteDraft,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";

export interface BundleSaveConfirmation {
  writeDraft: ProviderBundleWriteDraft;
  unchangedBundle?: ProviderBundleView;
  preview?: ProviderBundleRebindPreview;
  market?: { impacts: BundleMarketImpact[]; buyers: number; whole?: boolean };
}

export function bundleMarketConfirmation(
  saved: ProviderBundleEditorDraft,
  draft: ProviderBundleEditorDraft,
  share?: SoldShare,
  closing?: CoreProviderApp[],
  shareImpacts: BundleMarketImpact[] = [],
): BundleSaveConfirmation["market"] {
  const sale = share?.marketSale;
  if (!sale) return;
  const impacts = [...bundleMarketImpacts(saved, draft, share, closing), ...shareImpacts];
  if (!impacts.length) return;
  // A closed offer no longer says so, but its renter may still be there.
  return { impacts, buyers: sale.affectedBuyers, whole: sale.daily.whole || !!share.wholeRental };
}

export class BundleSaveUncertainError extends Error {
  public readonly diagnostics: string;
  constructor(public readonly latest?: ProviderBundleView, writeError?: unknown, readBackError?: unknown) {
    super(
      "Provider save result is uncertain; review the latest configuration before retrying",
    );
    this.name = "BundleSaveUncertainError";
    const statuses = [writeError, readBackError].flatMap(error =>
      error instanceof HttpResponseError && error.status >= 400 && error.status <= 599 ? [`HTTP ${error.status}`] : [],
    );
    this.diagnostics = [...new Set(statuses)].join(" / ");
  }
}

/**
 * Rebase only when read-back matches the requested non-secret configuration.
 * Creation keeps its original idempotency key; unrelated concurrent edits must
 * still fail the original revision check instead of being overwritten. A newer
 * revision cannot prove that a redacted credential replacement was committed.
 */
export function reconcileBundleSaveDraft(
  draft: ProviderBundleEditorDraft,
  latest: ProviderBundleView,
): ProviderBundleEditorDraft | undefined {
  if (
    draft.expectedRevision === undefined ||
    latest.id !== draft.id ||
    latest.revision < draft.expectedRevision ||
    latest.revision > draft.expectedRevision + 1
  ) {
    return;
  }
  const requested = toProviderBundleWriteDraft(draft);
  const credentialPatches = [
    requested.credentialPatches,
    ...requested.surfaces.map((surface) => surface.credentialPatches),
  ];
  if (
    latest.revision !== draft.expectedRevision &&
    credentialPatches.some((patches) =>
      Object.values(patches ?? {}).some((patch) => patch.action !== "keep"),
    )
  ) {
    return;
  }
  const projection = (write: ProviderBundleWriteDraft) => {
    const {
      expectedRevision: _revision,
      clientRequestId: _request,
      credentialPatches: _credentials,
      ...config
    } = write;
    return {
      ...config,
      surfaces: config.surfaces.map(
        ({ credentialPatches: _patches, ...surface }) => surface,
      ),
    };
  };
  const observed = toProviderBundleWriteDraft(editProviderBundleDraft(latest));
  if (
    stableStringify(projection(requested)) !==
    stableStringify(projection(observed))
  ) {
    return;
  }
  return {
    ...draft,
    expectedRevision: latest.revision,
    clientRequestId: undefined,
  };
}

// A lost response is not proof of failure. Read back, preserve the user's draft,
// and require another explicit save instead of repeating credential changes.
async function writeProvider(
  id: string,
  write: () => Promise<ProviderBundleView>,
): Promise<ProviderBundleView> {
  try {
    return await write();
  } catch (error) {
    if (
      error instanceof HttpResponseError &&
      ((error.status < 500 && error.status !== 408) ||
        // Router confirmation failed before the Client could persist this change.
        (error.status === 503 && error.code === "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UNAVAILABLE"))
    ) {
      throw error;
    }
    let readBackError: unknown;
    const latest = await providersApi.getBundle(id).catch((failure: unknown) => {
      readBackError = failure;
      return undefined;
    });
    throw new BundleSaveUncertainError(latest, error, readBackError);
  }
}

export function renameBundle(id: string, expectedRevision: number, name: string) {
  return writeProvider(id, () => providersApi.upsertBundle({ id, expectedRevision, name }));
}

export function providerDraftFingerprint(draft: ProviderBundleEditorDraft) {
  const policy = (
    value: Pick<ProviderBundleEditorDraft, "modelPolicy" | "requestFilter" | "upstreamModel">,
    active: boolean,
  ) => ({
    modelPolicy: active ? modelPolicySignature(value) : undefined,
    filterDrafts: undefined,
    showEmptyModelError: undefined,
    requestFilter: undefined,
    upstreamModel: undefined,
  });
  // How a value was entered is not part of what will be saved.
  const { shared: _shared, ...saved } = draft;
  return stableStringify({
    ...saved,
    ...policy(draft, draft.modelPolicyScope === "global"),
    surfaces: draft.surfaces.map(({ follows: _follows, protocolMode: _mode, ...surface }) => ({
      ...surface,
      ...policy(surface, draft.modelPolicyScope === "per_app"),
    })),
  });
}

function assertValidRequestFilters(draft: ProviderBundleEditorDraft) {
  const filterIssue = requestFilterIssues(draft).next().value;
  if (filterIssue) throw new Error(filterIssue.message);
}

export async function prepareBundleProviderSave(
  draft: ProviderBundleEditorDraft,
  baseline?: ProviderBundleView,
  share?: SoldShare,
  shareImpacts: BundleMarketImpact[] = [],
): Promise<
  | { kind: "saved"; bundle: ProviderBundleView }
  | { kind: "confirm"; confirmation: BundleSaveConfirmation }
> {
  assertValidRequestFilters(draft);
  const saved = baseline && editProviderBundleDraft(baseline);
  const unchangedBundle = saved && providerDraftFingerprint(draft) === providerDraftFingerprint(saved)
    ? baseline : undefined;
  if (unchangedBundle && !shareImpacts.length) {
    return { kind: "saved", bundle: unchangedBundle };
  }
  const writeDraft = structuredClone(toProviderBundleWriteDraft(draft));
  const changesBinding =
    !unchangedBundle && baseline &&
    writeDraft.surfaces.some((surface) => {
      const before = baseline.surfaces[surface.app]?.customBinding;
      return (
        before &&
        stableStringify(before) !== stableStringify(surface.customBinding)
      );
    });
  const preview = changesBinding ? await providersApi.previewBundleRebind(writeDraft) : undefined;
  const market = saved && bundleMarketConfirmation(saved, draft, share, undefined, shareImpacts);
  if (preview || market) {
    return { kind: "confirm", confirmation: { writeDraft, preview, market, unchangedBundle } };
  }
  return {
    kind: "saved",
    bundle: await writeProvider(draft.id, () =>
      providersApi.upsertBundle(writeDraft),
    ),
  };
}

export async function applyBundleProviderSave(
  draft: ProviderBundleEditorDraft,
  confirmation: BundleSaveConfirmation,
): Promise<ProviderBundleView> {
  assertValidRequestFilters(draft);
  const { writeDraft, preview } = confirmation;
  if (
    stableStringify(toProviderBundleWriteDraft(draft)) !==
    stableStringify(writeDraft)
  ) {
    throw new HttpResponseError(
      "Provider draft changed; preview the binding changes again",
      409,
      { code: "tokenswitch_provider_preview_conflict" },
    );
  }
  if (confirmation.unchangedBundle) return confirmation.unchangedBundle;
  return writeProvider(draft.id, () => preview
    ? providersApi.applyBundleRebind(writeDraft, preview.previewToken)
    : providersApi.upsertBundle(writeDraft),
  );
}
