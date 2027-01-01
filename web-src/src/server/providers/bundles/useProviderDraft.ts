import { parseShareTokenLimit } from "@/utils/shareFormUtils";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ShareRecord } from "@/lib/api/share";
import { stableStringify } from "@/lib/stableStringify";
import {
  normalizeBundleTestApp,
  type BundleSurfaceEditorDraft,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";
import { providerDraftFingerprint } from "./bundleSave";
import { createBundleShareDraft, shareForBundle } from "./bundleShare";

export function useProviderDraft(initial: () => ProviderBundleEditorDraft, shares?: ShareRecord[]) {
  const [draft, setDraft] = useState(initial);
  const existingShare = shareForBundle(shares, draft.id);
  const [shareDraft, setShareDraft] = useState(() => createBundleShareDraft(existingShare, draft.expectedRevision === undefined));
  const [shareSavePending, setShareSavePending] = useState(false);
  const [baseline, setBaseline] = useState(draft);
  const [shareBaseline, setShareBaseline] = useState(shareDraft);
  const saved = useMemo(() => providerDraftFingerprint(baseline), [baseline]);
  const current = useMemo(() => providerDraftFingerprint(draft), [draft]);
  const savedShare = useMemo(() => stableStringify(shareBaseline), [shareBaseline]);
  const currentShare = useMemo(() => {
    const amount = parseShareTokenLimit(shareDraft.tokenLimit);
    const tokenLimit = typeof amount === "number" ? String(amount) : amount === "unlimited" ? "" : shareDraft.tokenLimit;
    return stableStringify({ ...shareDraft, tokenLimit });
  }, [shareDraft]);
  const providerDirty = current !== saved;
  const shareDirty = currentShare !== savedShare;
  const dirty = providerDirty || shareDirty || shareSavePending;
  const remoteChanged =
    !!shares &&
    (shareDraft.baseline?.shareId !== existingShare?.id ||
      (shareDraft.baseline?.configRevision ?? 0) !== (existingShare?.configRevision ?? 0));

  const resetShare = useCallback((next: typeof shareDraft) => {
    setShareDraft(next);
    setShareBaseline(next);
    setShareSavePending(false);
  }, []);
  const lastRevision = useRef(existingShare?.configRevision);
  const lastId = useRef(existingShare?.id);
  useEffect(() => {
    if (
      !shares ||
      (lastId.current === existingShare?.id && lastRevision.current === existingShare?.configRevision)
    )
      return;
    lastId.current = existingShare?.id;
    lastRevision.current = existingShare?.configRevision;
    if (!shareDirty && !shareSavePending) resetShare(createBundleShareDraft(existingShare));
  }, [shares, existingShare, shareDirty, shareSavePending, resetShare]);

  // Provider-level test models belong to a specific automatic probe App. Keep
  // the other values only in this editing session, never in the write payload.
  const probeModels = useRef<Record<string, string>>({});
  function updateDraft(next: ProviderBundleEditorDraft) {
    probeModels.current[draft.testApp] = draft.testModel;
    const updated = normalizeBundleTestApp(next);
    if (updated.testApp !== draft.testApp) updated.testModel = probeModels.current[updated.testApp] ?? "";
    setDraft(updated);
  }
  function updateSurface(next: BundleSurfaceEditorDraft) {
    updateDraft({
      ...draft,
      surfaces: draft.surfaces.map((surface) => (surface.app === next.app ? next : surface)),
    });
  }
  function setInitialAccount(accountId: string, accountGeneration?: number) {
    setBaseline((current) => (current.accountId && (current.accountId !== accountId || current.accountGeneration != null)
      ? current : { ...current, accountId, accountGeneration }));
  }
  function resetProvider(next: ProviderBundleEditorDraft, original = next) {
    probeModels.current = {};
    setDraft(next);
    setBaseline(original);
  }
  return {
    draft,
    setDraft,
    resetProvider,
    setInitialAccount,
    updateDraft,
    updateSurface,
    providerDirty,
    baseline,
    shareDraft,
    setShareDraft,
    resetShare,
    existingShare,
    remoteChanged,
    shareDirty,
    shareSavePending,
    setShareSavePending,
    dirty,
  };
}
