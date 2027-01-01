import { parseShareTokenLimit } from "@/utils/shareFormUtils";
import type { ShareRouterSync } from "@/lib/api/share";
import { usageKeys } from "@/lib/query/usage";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { GrantReviewCancelled } from "@/lib/grant-capability-preview";
import { isShareRevisionConflict } from "@/lib/providerErrors";
import { HttpResponseError, readWebSessionToken } from "@/lib/runtime";
import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import type { ProviderBundleView } from "@/lib/api/providers";
import { providersApi } from "@/lib/api/providers";
import { managedAccountKeys, shareKeys } from "@/lib/query";
import type { useProviderValidation } from "./useProviderValidation";
import {
  createBundleShareDraft,
  prepareBundleShare,
  shareLimitState,
  isValidShareSlug,
  saveBundleShare,
  bundleShareSaveNotice,
  shareAccessErrorKey,
  shareSubdomainErrorKey,
  type BundleShareSaveAttempt,
} from "./bundleShare";
import {
  editProviderBundleDraft,
  toProviderBundleWriteDraft,
  type BundleValidationIssue,
} from "./bundleDraft";
import {
  applyBundleProviderSave,
  BundleSaveUncertainError,
  prepareBundleProviderSave,
  providerDraftFingerprint,
  renameBundle,
  reconcileBundleSaveDraft,
  type BundleSaveConfirmation,
} from "./bundleSave";
import { bundleCredentialConflict, isBundleRefreshConflict } from "./bundleErrors";
import { firstBundleValidationIssue } from "./bundleValidation";
import { bundleShareImpacts } from "./bundleMarketImpact";

import { newInvitations, type ShareInvitation } from "./ShareInvitation";
import type { useProviderDraft } from "./useProviderDraft";

export function useProviderSave({
  state,
  initial,
  validationState,
  focusIssue,
  openShare,
  onSaved,
  mergingPolicies,
  shareUnavailable,
}: {
  state: ReturnType<typeof useProviderDraft>;
  initial?: ProviderBundleView;
  validationState: ReturnType<typeof useProviderValidation>;
  focusIssue: (issue: BundleValidationIssue) => void;
  openShare: (field?: string) => void;
  onSaved: (bundle: ProviderBundleView, opened?: boolean, invitation?: ShareInvitation) => void;
  mergingPolicies: boolean;
  shareUnavailable: boolean;
}) {
  const { t } = useTranslation();
  const tenant = useWorkspaceScope().role === "tenant";
  const queryClient = useQueryClient();
  const {
    draft,
    shareDraft,
    resetProvider,
    resetShare,
    providerDirty,
    existingShare,
    remoteChanged,
    setShareSavePending,
  } = state;
  const { setValidation } = validationState;
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const [savedBundle, setSavedBundle] = useState(initial);
  const shareSaveAttempt = useRef<BundleShareSaveAttempt>();
  // If an idempotent save lost its response the polling query may have
  // already advanced. Only the exact request, session and provider revision
  // may replay the existing operation. An edited draft must resolve conflicts.
  const attempt = shareSaveAttempt.current;
  const canReplay =
    !!attempt &&
    attempt.draft === shareDraft &&
    !providerDirty &&
    attempt.providerRevision === savedBundle?.revision &&
    attempt.params.bundleId === draft.id &&
    attempt.session === readWebSessionToken();
  const shareConflict = remoteChanged && !canReplay;
  const [receipt, setReceipt] = useState<{ id: string; revision: number; sync: ShareRouterSync }>();
  const matchingReceipt =
    receipt &&
    receipt.id === shareDraft.baseline?.shareId &&
    receipt.revision === shareDraft.baseline.configRevision
      ? receipt.sync
      : undefined;
  const reported = existingShare?.routerSync;
  const sync =
    matchingReceipt &&
    (remoteChanged || !reported || (reported.status === "pending" && matchingReceipt.status === "rejected"))
      ? matchingReceipt
      : reported;
  const [stage, setStage] = useState<"provider" | "share" | "sync" | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [publishError, setPublishError] = useState<string>();
  const [localShareError, setLocalShareError] = useState<string | null>(null);
  useEffect(() => {
    setLocalShareError(null);
  }, [shareDraft]);
  type ReviewedSave = BundleSaveConfirmation & {
    shareDraft: typeof shareDraft;
    prepared: ReturnType<typeof prepareBundleShare>;
  };
  const [saveConfirmation, setSaveConfirmation] = useState<ReviewedSave | null>(null);
  const [shareAccessError, setShareAccessError] = useState<string | null>(null);
  const [subdomainError, setSubdomainError] = useState<string | null>(null);
  useEffect(() => setSubdomainError(null), [shareDraft.subdomain, shareDraft.baseline]);

  const submit = async (confirmation?: ReviewedSave) => {
    if (savingRef.current || mergingPolicies) return;
    setPublishError(undefined);
    setSaveError(null);
    setLocalShareError(null);
    // A preset's local name has no Share settings to publish. Custom names
    // are public and keep the existing Share preflight and sync sequence.
    const localRename = savedBundle && draft.familyId !== "family.custom_http" &&
      providerDirty && !state.shareDirty && !state.shareSavePending &&
      providerDraftFingerprint({ ...draft, name: state.baseline.name }) === providerDraftFingerprint(state.baseline);
    const nextValidation = localRename && draft.name.trim() ? null : firstBundleValidationIssue(draft);
    setValidation(nextValidation);
    if (nextValidation) {
      setSaveConfirmation(null);
      focusIssue(nextValidation);
      return;
    }
    if (shareUnavailable || shareConflict || (remoteChanged && attempt?.session !== readWebSessionToken())) {
      setSaveConfirmation(null);
      openShare();
      return;
    }
    // A new, disabled Share has no settings to write. An existing paused
    // Share still owns its slug, quotas and grants, and must be validated.
    const effectiveShare =
      !shareDraft.enabled && !shareDraft.baseline ? createBundleShareDraft() : shareDraft;
    // A preset such as "1 hour" must save the exact time shown in the dialog.
    if (confirmation?.shareDraft !== shareDraft) confirmation = undefined;
    let prepared;
    try {
      prepared = localRename && savedBundle
        ? { rename: savedBundle.revision }
        : confirmation?.prepared ?? prepareBundleShare(effectiveShare);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setSaveConfirmation(null);
      setLocalShareError(message);
      toast.error(message);
      openShare(
        shareDraft.subdomain && !isValidShareSlug(shareDraft.subdomain)
          ? "bundle-share-subdomain"
          : parseShareTokenLimit(shareDraft.tokenLimit, shareDraft.baseline?.tokenLimit) === "invalid"
            ? "bundle-share-token-limit"
            : shareLimitState(shareDraft.parallelLimit, shareDraft.baseline?.parallelLimit) === "invalid"
              ? "bundle-share-parallel-limit"
              : undefined,
      );
      return;
    }
    setStage("provider");
    savingRef.current = true;
    setSaving(true);
    setShareAccessError(null);
    setSubdomainError(null);
    const session = readWebSessionToken();
    let providerSaved = false;
    const refreshName = (saved: ProviderBundleView) => {
      if (!savedBundle || saved.name === savedBundle.name) return;
      void queryClient.invalidateQueries({ queryKey: usageKeys.all });
      void queryClient.invalidateQueries({ queryKey: shareKeys.health() });
    };
    const acceptBundle = (saved: ProviderBundleView) => {
      refreshName(saved);
      setSavedBundle(saved);
      setSaveConfirmation(null);
      resetProvider(editProviderBundleDraft(saved));
    };
    try {
      if ("rename" in prepared) {
        const saved = await renameBundle(draft.id, prepared.rename, draft.name.trim());
        acceptBundle(saved);
        await queryClient.invalidateQueries({ queryKey: ["provider-bundles"] });
        toast.success(t(tenant ? "provider.tenantSaved" : "providerBundle.saved"));
        onSaved(saved);
        return;
      }
      if (draft.familyId === "family.custom_http" && (!confirmation || confirmation.preview)) {
        await providersApi.validateBundleDraft(toProviderBundleWriteDraft(draft), shareDraft.enabled);
      }
      const result = confirmation
        ? {
            kind: "saved" as const,
            bundle: await applyBundleProviderSave(draft, confirmation),
          }
        : await prepareBundleProviderSave(draft, savedBundle, existingShare,
            bundleShareImpacts(
              existingShare && effectiveShare.clearTotal ? { ...existingShare, tokensUsed: 0 } : existingShare,
              effectiveShare.enabled, prepared));
      if (result.kind === "confirm") {
        setSaveConfirmation({ ...result.confirmation, shareDraft, prepared });
        return;
      }
      const saved = result.bundle;
      providerSaved = true;
      acceptBundle(saved);
      setStage("share");
      setShareSavePending(true);
      const savedShare = await saveBundleShare(saved.id, effectiveShare, existingShare, {
        providerRevision: saved.revision,
        session,
        attempt: shareSaveAttempt,
        prepared,
      });
      if (effectiveShare.enabled && !savedShare) throw new Error(t("connection.unavailable"));
      if (prepared.changesPermissions) {
        void queryClient.invalidateQueries({ queryKey: [...usageKeys.home, "owner", "overview"] });
      }
      const savedShareDraft = savedShare ? createBundleShareDraft(savedShare) : shareDraft;
      resetShare(savedShareDraft);
      setReceipt(
        savedShare?.routerSync
          ? { id: savedShare.id, revision: savedShare.configRevision, sync: savedShare.routerSync }
          : undefined,
      );
      setStage("sync");
      await Promise.allSettled([
        queryClient.invalidateQueries({ queryKey: ["provider-bundles"] }),
        queryClient.invalidateQueries({ queryKey: shareKeys.list() }),
        queryClient.invalidateQueries({ queryKey: managedAccountKeys.all }),
      ]);
      // Only a save the Router holds reads as success. The Client reports it
      // in `routerSync`; nothing here is inferred from revisions or text.
      const notice = bundleShareSaveNotice(savedShare);
      if (notice.kind === "rejected") {
        // Saved here, but the Router keeps serving the previous version, so
        // the editor stays open beside the reason.
        const reason = notice.accessErrorKey
          ? t(notice.accessErrorKey)
          : t("providerBundle.shareRouterRejected", {
              error: notice.detail ?? "",
            });
        if (notice.accessErrorKey) setShareAccessError(reason);
        openShare();
        if (!tenant) toast.error(reason, { duration: 15_000 });
        return;
      }
      if (notice.kind === "pending") {
        if (!tenant) toast.warning(t("providerBundle.shareRouterPending"), {
          description: notice.detail,
          duration: 15_000,
        });
        if (!existingShare && savedShare) onSaved(saved, true);
        else openShare();
        return;
      } else {
        toast.success(tenant ? t("provider.tenantSaved") : t("providerBundle.saved", { defaultValue: "服务已保存" }));
      }
      const invitation = !tenant && savedShare && newInvitations(effectiveShare, savedShare);
      if (invitation) {
        onSaved(saved, false, invitation);
      } else if (effectiveShare.enabled && savedShare && (!existingShare || existingShare.status === "paused")) {
        onSaved(saved, true);
      } else {
        onSaved(saved);
      }
    } catch (error) {
      setSaveConfirmation(null);
      if (error instanceof BundleSaveUncertainError && error.latest) {
        const latest = error.latest;
        const recovered = reconcileBundleSaveDraft(draft, latest);
        if (recovered) {
          setSavedBundle(latest);
          resetProvider(recovered, editProviderBundleDraft(latest));
          if (!localRename) setShareSavePending(true);
          refreshName(latest);
        }
      }
      await Promise.allSettled([
        queryClient.invalidateQueries({ queryKey: ["provider-bundles"] }),
        queryClient.invalidateQueries({ queryKey: shareKeys.list() }),
        queryClient.invalidateQueries({ queryKey: managedAccountKeys.all }),
      ]);
      if (error instanceof GrantReviewCancelled) {
        setSaveError(t("providerEdit.reviewPending"));
        openShare();
        return;
      }
      const conflict = bundleCredentialConflict(error, t);
      if (conflict) {
        setValidation(conflict);
        focusIssue(conflict);
      }
      // The Provider may already be saved when the Router refuses a Share field.
      const code = error instanceof HttpResponseError ? error.code : undefined;
      const addressKey = shareSubdomainErrorKey(code);
      const fieldKey = addressKey ?? shareAccessErrorKey(code);
      const fieldError = code === "SHARE_SUBDOMAIN_CONFLICT" && error instanceof HttpResponseError
        ? error.message : fieldKey ? t(fieldKey) : null;
      if (addressKey) setSubdomainError(fieldError);
      else if (fieldError) setShareAccessError(fieldError);
      const message =
        fieldError ?? conflict?.message ?? (error instanceof Error ? error.message : String(error));
      if (tenant && providerSaved && shareDraft.enabled && !conflict && !fieldError) {
        setPublishError(message);
        openShare();
        return;
      }
      let failure = message;
      if (error instanceof BundleSaveUncertainError) {
        failure = t(error.latest ? "providerBundle.saveUncertainReadBack" : "providerBundle.saveUncertain");
        if (error.diagnostics) {
          failure = t("operationError.withHttp", { message: failure, diagnostics: error.diagnostics });
        }
      } else if (isBundleRefreshConflict(error)) {
        failure = t("operationError.editRevision");
      } else if (error instanceof HttpResponseError && isShareRevisionConflict(error)) {
        failure = t("operationError.shareEditRevision");
      } else if (providerSaved && (providerDirty || !savedBundle)) {
        failure = t("providerBundle.shareSaveFailed", { error: message });
      }
      setSaveError(conflict || fieldError ? null : failure);
      if (providerSaved && !conflict) openShare(addressKey ? "bundle-share-subdomain" : undefined);
      toast.error(failure);
    } finally {
      savingRef.current = false;
      setSaving(false);
      setStage(null);
    }
  };

  return {
    submit,
    sync,
    shareConflict,
    saving,
    savedBundle,
    stage,
    saveError: localShareError ?? saveError,
    tenant,
    publishError,
    setSaveError,
    saveConfirmation,
    setSaveConfirmation,
    subdomainError,
    shareAccessError:
      matchingReceipt?.status === "rejected" && sync?.status === "synced" ? null : shareAccessError,
    setShareAccessError,
  };
}
