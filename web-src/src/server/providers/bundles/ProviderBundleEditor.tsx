import type { ServerNavigation } from "@/hooks/useServerNavigation";
import { ShareConnectionDialog } from "@/components/ShareConnectionDialog";
import { canConnect } from "@/lib/shareConnection";
import { draftModelSummary, providerChangeWarnings } from "./modelPolicySummary";
import { ProviderDiagnosticsSection } from "./ProviderDiagnosticsSection";
import { ProviderFeaturesSection } from "./ProviderFeaturesSection";
import { ProviderConnectionSection } from "./ProviderConnectionSection";
import { AccountRepair } from "./AccountRepair";
import { CodeBuddyAccountOps, WorkBuddyAccountOps } from "./BuddyAccountSettings";
import { OpenAiApiAccount } from "./OpenAiApiAccount";
import { ProviderAccountOpsCard } from "./ProviderAccountOpsCard";
import { protocolLabel, authSchemeLabel } from "./bundleFields";
import { SurfaceRuntimeDetails } from "./SurfaceEditor";
import type { ShareInvitation } from "./ShareInvitation";
import { ProviderShareSection } from "./ProviderShareSection";
import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import {
  ArrowLeft,
  ArrowLeftRight,
  Bot,
  ChevronRight,
  Layers,
  LoaderCircle,
  Save,
  NotebookPen,
} from "lucide-react";
import { toast } from "sonner";
import { BundleModelPolicyFields, sharedModelPolicySurfaces } from "./BundleModelPolicyFields";
import { useBundleModelCatalogs } from "./useBundleModelCatalogs";
import { resolveBundleIcon } from "./bundleIcon";

import { ConfirmDialog } from "@/components/ConfirmDialog";
import { ProviderIconControl } from "@/components/providers/ProviderIconControl";
import {
  ProviderDisclosures,
  useDisclosurePreferences,
  type ProviderDisclosureValues,
} from "@/components/providers/providerDisclosures";
import { AccountServices } from "@/components/providers/forms/AccountUsage";
import { AccountLoginExpired } from "@/components/providers/forms/ManagedAccountBadge";
import { ClaudeLimitResetPanel } from "@/components/providers/forms/ClaudeLimitResetPanel";
import { CodexBankedResetPanel } from "@/components/providers/forms/CodexBankedResetPanel";
import { CodexReferralPanel } from "@/components/providers/forms/CodexReferralPanel";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import type {
  ProviderBundleView,
  ProviderDraftProbe,
  ProviderHealthCheckConfig,
  ProviderRequestDefaults,
} from "@/lib/api/providers";
import { providersApi } from "@/lib/api/providers";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { useUnsavedChangesGuard } from "@/hooks/useUnsavedChangesGuard";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { useClientTunnelQuery, useManagedAccountsQuery, useSharesQuery } from "@/lib/query";
import {
  driverForProfile,
  familyById,
  profileById,
  type CoreProviderApp,
  type ProviderFamilySpec,
} from "@/server/providerRegistry";
import { useProviderValidation } from "./useProviderValidation";
import { useProviderDraft } from "./useProviderDraft";
import { useProviderSave } from "./useProviderSave";
import type { BundleSaveConfirmation } from "./bundleSave";
import { cn } from "@/lib/utils";
import { bundleShareLimits, createBundleShareDraft, shareAccessSummary, type ShareFocus } from "./bundleShare";
import {
  automaticBundleProbeApp,
  bundleValidationIssues,
  usageCredentialSlots,
  changeModelPolicyScope,
  updateSurfaceModel,
  effectiveSurfacePolicy,
  bundleProbeModel,
  BUNDLE_TEST_APP_ORDER,
  excludedProbeModel,
  duplicateProviderBundleDraft,
  editProviderBundleDraft,
  normalizeRequestFilter,
  providerBundleWebsiteEditable,
  resolvePersistedClaudeControlTarget,
  resolvePersistedCodexControlTarget,
  type BundleValidationField,
  type BundleValidationIssue,
} from "./bundleDraft";
import { createDraftForSelectedFamily } from "./bundleDefaults";
import { bundleValidationFieldId } from "./bundleValidation";
import { familyLabel, preferredManagedAccount, recommendedFamily } from "./familyCatalog";
import { FamilyPicker } from "./FamilyPicker";
import { TenantPublishError } from "./TenantPublishError";
import {
  draftClientCoverage,
  isRetiredBundle,
  isRetiredCursorBundle,
  providerBundlePrimaryResource,
  providerBundleTestResource,
  savedManagedAccount,
  servicesUsingAccounts,
} from "./bundleCard";
import { useProviderHealth } from "@/lib/query/providerHealth";
import { readUpstreamModel, readModelPolicy } from "@/server/providers/editor/providerDraft";
import { BundleClientSummary } from "./BundleClientSummary";
import { BundleClientsPanel } from "./BundleClientsPanel";
import { APP_LABELS } from "./bundleApps";
import { bundleMarketText } from "./bundleMarketText";
import { ConfigCard, FlatCardsProvider, SectionVisible } from "./ConfigCard";
import { interfaceConflict } from "./customConnection";
import {
  EDITOR_SECTIONS,
  EditorSectionNav,
  type EditorSection,
  type EditorSectionState,
} from "./EditorSectionNav";
import { ProviderTimeoutsCard } from "./ProviderTimeoutsCard";
import { StatusDot, readinessTone, type ReadinessTone } from "./StatusDot";
import { connectionIssue, useDraftCheck, withCheckedTestModels } from "./useDraftCheck";
import { bundleReadiness } from "./bundleReadiness";

interface ProviderBundleEditorProps {
  navigation?: ServerNavigation;
  leaveRef?: React.Ref<(leave: () => void) => void>;
  initialFamilyId?: string;
  initialAccountId?: string;
  bundlesStatus?: "pending" | "success" | "error";
  onCreateGrok?: () => void;
  bundle?: ProviderBundleView;
  bundles?: ProviderBundleView[];
  duplicate?: boolean;
  repairAccountId?: string;
  repairReason?: string;
  initialSection?: "share" | ShareFocus | "model" | "clients" | "repair" | "usageKey";
  onCancel: () => void;
  onSaved: (bundle: ProviderBundleView, opened?: boolean, invitation?: ShareInvitation) => void;
  onOpenShareSettings?: () => void;
}

/**
 * Two frames, not one: opening a card is a state change, and Radix only mounts the
 * collapsed content on the commit after that, so a single rAF finds nothing.
 */
function focusWhenRendered(
  editor: HTMLElement | null,
  id: string,
  block: ScrollLogicalPosition,
  fallbackId?: string,
) {
  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      if (!editor?.isConnected) return;
      let field = editor.querySelector<HTMLElement>("#" + id);
      if (fallbackId && (!field || field.matches(":disabled")))
        field = editor.querySelector("#" + fallbackId);
      field?.scrollIntoView?.({ behavior: "smooth", block });
      field?.focus({ preventScroll: true });
    });
  });
}

type ConfigCardId = "identity" | "share" | "surfaces" | "diagnostics" | "transport" | "features" | "clients";

/** Where a save-blocking issue lives, so that its field can be brought into view. */
function sectionForField(field: BundleValidationField, custom: boolean): EditorSection {
  switch (field) {
    case "modelScope":
    case "modelPolicy":
    case "upstreamModel":
      return "models";
    case "surfaces":
      return custom ? "connection" : "models";
    case "testApp":
    case "testModel":
    case "surfaceTestModel":
      return "health";
    case "timeoutSeconds":
    case "streamFirstByteTimeoutSeconds":
    case "streamIdleTimeoutSeconds":
      return "advanced";
    default:
      return "connection";
  }
}

/** The card holding that field while creating, where optional sections are folded. */
const CREATE_CARDS: Partial<Record<EditorSection, ConfigCardId>> = {
  models: "surfaces",
  health: "diagnostics",
  advanced: "transport",
};

const INITIAL_SECTIONS = {
  repair: "connection",
  usageKey: "connection",
  model: "models",
  share: "access",
  parallel: "access",
  addUser: "access",
  ownerOnly: "access",
  quota: "access",
  expiry: "access",
  clients: "access",
} as const;

function endpointHost(endpoint: string): string {
  try {
    return new URL(endpoint.trim()).host;
  } catch {
    return "";
  }
}

function RetiredProviderPreview({
  bundle,
  onCancel,
  onCreateGrok,
}: {
  bundle: ProviderBundleView;
  onCancel: () => void;
  onCreateGrok?: () => void;
}) {
  const { t } = useTranslation();
  const references = useQuery({
    queryKey: ["retired-provider-references", bundle.id, bundle.revision],
    queryFn: () => providersApi.getBundleDeletePreview(bundle.id),
    staleTime: 0,
  });
  const cursor = isRetiredCursorBundle(bundle);
  const shareList = references.isError
    ? t("cursorRetirement.readError")
    : references.data
      ? references.data.shareIds.join(", ") || t("cursorRetirement.none")
      : t("common.loading");

  return (
    <section className="space-y-4 rounded-lg border p-5">
      <h2 className="text-lg font-semibold">
        {bundle.name} · {t(cursor ? "cursorRetirement.preview" : "providerRetirement.details")}
      </h2>
      <p>{t(cursor ? "cursorRetirement.instructions" : "providerRetirement.instructions")}</p>
      <ul className="space-y-1">
        {Object.values(bundle.surfaces).map((resource) => {
          const settings = { ...resource.provider.settingsConfig };
          const profile = resource.profileId ? profileById(resource.profileId) : undefined;
          const model = readUpstreamModel(settings) || profile?.defaultUpstreamModel;
          const passthrough = profile && readModelPolicy(settings, profile) === "passthrough";
          const fast =
            !passthrough &&
            model &&
            ["cursor-composer-fast", "composer-2.5-fast", "grok-composer", "grok-composer-2.5-fast"].includes(
              model,
            );
          return (
            <li key={resource.app}>
              <strong>{APP_LABELS[resource.app]}</strong>
              {" · "}
              {passthrough ? t("providerBundle.allPassthrough") : model || "—"}
              {cursor && (
                <>
                  {" · "}
                  {t(fast ? "cursorRetirement.fast" : "cursorRetirement.selectModel")}
                </>
              )}
            </li>
          );
        })}
      </ul>
      <p>
        {t("cursorRetirement.shares")} · {shareList}
      </p>
      {cursor && <p>{t("cursorRetirement.ledger")}</p>}
      <div className="flex gap-2">
        <Button variant="outline" onClick={onCancel}>
          {t("common.back")}
        </Button>
        {cursor && onCreateGrok && <Button onClick={onCreateGrok}>{t("cursorRetirement.create")}</Button>}
      </div>
    </section>
  );
}

function saveDialogText(confirmation: BundleSaveConfirmation | null, t: TFunction) {
  const { market, preview } = confirmation ?? {};
  const rebind = preview ? [
    ...preview.changes.map(({ app, before, after }) =>
      `${APP_LABELS[app]}: ${protocolLabel(before.upstreamProtocol)} / ${authSchemeLabel(before.authScheme, before.upstreamProtocol)} → ${protocolLabel(after.upstreamProtocol)} / ${authSchemeLabel(after.authScheme, after.upstreamProtocol)}`,
    ),
    t("providerBundle.rebindShares", { count: preview.shareIds.length }),
  ].join("\n\n") : "";
  if (!market) return { title: t("providerBundle.rebindTitle"), message: rebind };

  const { title, lines, details } = bundleMarketText(market, t);
  if (preview) details.push(t("providerBundle.rebindTitle"), rebind);
  if (market.impacts.some(({ kind }) => kind === "limit" || kind === "expiry")) {
    details.push(t("providerBundle.marketEdit.resume"));
  }
  return {
    title,
    message: lines.join("\n\n"),
    options: (
      <div hidden={!details.length} className="provider-market-edit-details min-h-0 overflow-y-auto whitespace-pre-line px-6 pt-3 text-left text-sm leading-relaxed text-muted-foreground [overflow-wrap:anywhere]">
        {details.join("\n\n")}
      </div>
    ),
  };
}

export function ProviderBundleEditor(props: ProviderBundleEditorProps) {
  const workspace = useWorkspaceScope();
  if (props.bundle && isRetiredBundle(props.bundle)) {
    return (
      <RetiredProviderPreview
        bundle={props.bundle}
        onCancel={props.onCancel}
        onCreateGrok={props.onCreateGrok}
      />
    );
  }
  const workspaceId =
    workspace.role === "tenant" ? ["tenant", workspace.leaseId ?? workspace.tenantEmail] : ["owner"];
  const editorKey = JSON.stringify([
    ...workspaceId,
    props.bundle?.id,
    props.duplicate,
    props.initialFamilyId,
    props.initialAccountId,
  ]);
  return <ActiveProviderBundleEditor key={editorKey} {...props} workspaceId={workspaceId} />;
}

function ActiveProviderBundleEditor({
  navigation,
  onOpenShareSettings,
  leaveRef,
  initialFamilyId,
  initialAccountId,
  bundlesStatus = "success",
  workspaceId,
  bundle,
  bundles = [],
  duplicate = false,
  initialSection,
  repairAccountId,
  repairReason,
  onCancel,
  onSaved,
}: ProviderBundleEditorProps & { workspaceId: (string | null | undefined)[] }) {
  const { t } = useTranslation();
  const initialFamily = (initialFamilyId && familyById(initialFamilyId)) || recommendedFamily();
  const sharesQuery = useSharesQuery();
  const existingNames = bundles.map(item => item.name);
  const nameEdited = useRef(false);
  const state = useProviderDraft(
    () =>
      bundle
        ? duplicate
          ? duplicateProviderBundleDraft(bundle, existingNames)
          : editProviderBundleDraft(bundle)
        : createDraftForSelectedFamily(initialFamily, existingNames),
    sharesQuery.data,
  );
  const {
    draft,
    setDraft,
    resetProvider,
    updateSurface,
    existingShare,
    shareDraft,
    setShareDraft,
    resetShare,
    shareDirty,
    providerDirty,
    dirty,
    shareSavePending,
    baseline,
  } = state;
  const persisted = (Boolean(bundle) && !duplicate) || draft.expectedRevision !== undefined;
  const family = familyById(draft.familyId) ?? initialFamily;
  const websiteEditable = providerBundleWebsiteEditable(family);
  // New and duplicate drafts have their own UUID, which is retained on save.
  const disclosures = useDisclosurePreferences(
    `provider-disclosures:v1:${JSON.stringify([...workspaceId, draft.id])}`,
  );
  const activeApp =
    draft.surfaces.find((surface) => surface.app === disclosures.values.activeApp)?.app ?? null;
  const preferredApp = activeApp ?? draft.surfaces.find((s) => s.enabled)?.app ?? draft.surfaces[0]?.app;
  const sharedSurfaces = sharedModelPolicySurfaces(draft);
  const hasSharedPanel = draft.surfaces.length > 1 && sharedSurfaces.length > 0;
  const [mergingPolicies, setMergingPolicies] = useState(false);
  // Choosing a type is the first of two screens; a known type skips it.
  const [picked, setPicked] = useState(duplicate || !!initialFamilyId);
  const [createStep, setCreateStep] = useState<"family" | "connect">(picked ? "connect" : "family");
  const [section, setSection] = useState<EditorSection>(
    typeof initialSection === "object" ? "access" : initialSection ? INITIAL_SECTIONS[initialSection] : "connection",
  );
  // A section starts on its first visit and then keeps its state, such as a
  // sign-in waiting for approval.
  const [visited, setVisited] = useState<ReadonlySet<EditorSection>>(() => new Set([section]));
  const showSection = (next: EditorSection) => {
    setSection(next);
    setVisited((current) => (current.has(next) ? current : new Set([...current, next])));
  };
  const modelRequired = useMemo(
    () =>
      [...bundleValidationIssues(createDraftForSelectedFamily(family))].some(
        ({ field }) => field === "upstreamModel",
      ),
    [family],
  );
  const isCardVisible = (card: ConfigCardId, home: EditorSection) =>
    persisted
      ? visited.has(home) && (home !== "advanced" || disclosures.values[card] === true)
      : createStep === "connect" &&
        ((card === "surfaces" && modelRequired) ||
          (disclosures.values.more === true && disclosures.values[card] === true));
  useEffect(() => {
    setMergingPolicies(false);
  }, [createStep, section]);
  const [healthCheckConfig, setHealthCheckConfig] = useState<ProviderHealthCheckConfig | null>(null);
  const check = useDraftCheck(draft, healthCheckConfig?.testModels);
  const [copied, setCopied] = useState(Boolean(duplicate));
  const saveDraft = persisted || copied ? draft
    : withCheckedTestModels(draft, check.state?.results ?? [], healthCheckConfig?.testModels);
  const validationState = useProviderValidation(draft);
  const { issues, validation, setValidation, validationMessage } = validationState;
  const shareUnavailable = persisted && (!sharesQuery.data || Boolean(sharesQuery.isError));
  const {
    submit,
    saving,
    savedBundle,
    sync,
    tenant,
    publishError,
    shareConflict,
    stage,
    saveError,
    setSaveError,
    saveConfirmation,
    setSaveConfirmation,
    subdomainError,
    shareAccessError,
    setShareAccessError,
  } = useProviderSave({
    state: { ...state, draft: saveDraft },
    initial: duplicate ? undefined : bundle,
    validationState,
    focusIssue,
    openShare,
    onSaved,
    mergingPolicies,
    shareUnavailable,
  });
  // The dialog keeps its text while it fades out.
  const lastConfirmation = useRef(saveConfirmation);
  if (saveConfirmation) lastConfirmation.current = saveConfirmation;
  const shownConfirmation = saveConfirmation ?? lastConfirmation.current;
  const [requestDefaults, setRequestDefaults] = useState<ProviderRequestDefaults | null>(null);
  const editorRef = useRef<HTMLFieldSetElement>(null);
  const healthResource =
    savedBundle && (providerBundleTestResource(savedBundle) ?? providerBundlePrimaryResource(savedBundle));
  const { data: health } = useProviderHealth(
    healthResource?.provider.id ?? savedBundle?.id ?? "",
    healthResource?.app ?? savedBundle?.testApp ?? "",
  );
  const clientTunnelQuery = useClientTunnelQuery();
  const closeGuard = useUnsavedChangesGuard({
    active: true,
    dirty: dirty && !saving,
    onClose: onCancel,
  });
  useImperativeHandle(leaveRef, () => (leave) => {
    if (!saving) closeGuard.requestLeave(leave);
  }, [saving, closeGuard.requestLeave]);
  const accountsQuery = useManagedAccountsQuery();
  const credentialProfile = profileById(family.credentialProfileId);

  const enabledTestApps = BUNDLE_TEST_APP_ORDER.filter(
    (app) => automaticBundleProbeApp(draft.surfaces.filter((surface) => surface.app === app)) === app,
  );
  const testFieldsOpen =
    isCardVisible("diagnostics", "health") &&
    enabledTestApps.some((app) => !bundleProbeModel(draft, app).fixedModel);
  const codexDriverOptions = draft.surfaces.some((surface) => {
    const profile = profileById(surface.profileId);
    return profile ? driverForProfile(profile)?.driverId === "oauth.openai_codex" : false;
  });
  const driverFieldOpen =
    codexDriverOptions &&
    isCardVisible("features", "advanced") &&
    draft.surfaces.some(
      (surface) =>
        surface.app === "codex" &&
        surface.enabled &&
        (surface.driverOptions.codexImagesApiEnabled ??
          surface.driverOptions.codexImageGenerationEnabled ??
          true) &&
        surface.driverOptions.codexImageTransport !== "images" &&
        effectiveSurfacePolicy(draft, surface).modelPolicy !== "single",
    );
  const [accountChecked, setAccountChecked] = useState(false);
  useEffect(() => setAccountChecked(false), [draft.id, draft.accountId, draft.accountGeneration]);
  const modelCatalogs = useBundleModelCatalogs(
    family,
    draft,
    savedBundle,
    accountsQuery.isError ? undefined : accountsQuery.data,
    isCardVisible("surfaces", "models") || testFieldsOpen || driverFieldOpen || accountChecked,
    check.state?.results,
  );
  const { accounts } = modelCatalogs;
  const accountServices = useMemo(() => {
    const usage = new Map<string, ProviderBundleView[]>();
    if (bundlesStatus !== "success" || !accounts.length) return usage;
    const others = bundles.filter(item => item.id !== draft.id);
    for (const account of accounts) {
      const usedBy = servicesUsingAccounts(others, [account]);
      if (usedBy.length) usage.set(account.id, usedBy);
    }
    return usage;
  }, [accounts, bundles, bundlesStatus, draft.id]);
  const driverMenu = driverFieldOpen
    ? modelCatalogs.oauthCatalog(["codex"], "fixed")?.control.data
    : undefined;
  const claudeTarget = resolvePersistedClaudeControlTarget(savedBundle, draft);
  const codexControlTarget = codexDriverOptions
    ? resolvePersistedCodexControlTarget(savedBundle, draft, !savedBundle)
    : null;
  const codexControlAccount = codexControlTarget
    ? accounts.find((account) => account.id === codexControlTarget.accountId)
    : undefined;
  const codexControlWorkspaceId =
    codexControlAccount?.selected_workspace_id ?? codexControlAccount?.workspaces?.[0]?.id;
  const grokDriverOptions = draft.surfaces.some((surface) => {
    const profile = profileById(surface.profileId);
    return profile ? driverForProfile(profile)?.driverId === "oauth.grok_responses" : false;
  });
  const ownerEmail = existingShare?.ownerEmail ?? clientTunnelQuery.data?.config.ownerEmail ?? "";

  useEffect(() => {
    let active = true;
    const report = (error: unknown) => {
      if (active) toast.error(error instanceof Error ? error.message : String(error));
    };
    void providersApi
      .getRequestDefaults()
      .then((result) => {
        if (active) setRequestDefaults(result);
      })
      .catch(report);
    void providersApi
      .getHealthCheckConfig()
      .then((result) => {
        if (active) setHealthCheckConfig(result);
      })
      .catch(report);
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (credentialProfile?.credentialPolicy.mode !== "managed_account") return;
    if (draft.accountId) {
      if (draft.accountGeneration != null) return;
      const account = accounts.find((item) => item.id === draft.accountId);
      if (account?.authIdentityGeneration == null) return;
      if (state.baseline.accountId === account.id) {
        state.setInitialAccount(account.id, account.authIdentityGeneration);
      }
      setDraft((current) => {
        if (current.accountId !== account.id || current.accountGeneration != null) {
          return current;
        }
        return {
          ...current,
          accountGeneration: account.authIdentityGeneration,
        };
      });
      return;
    }
    if (persisted || (!copied && bundlesStatus === "pending")) return;
    const preferred = preferredManagedAccount(
      accounts,
      copied || bundlesStatus === "error" ? undefined : accountServices,
      draft.familyId === initialFamilyId ? initialAccountId : undefined,
    );
    if (!preferred) return;
    state.setInitialAccount(preferred.id, preferred.authIdentityGeneration);
    setDraft((current) => {
      if (current.accountId) return current;
      return {
        ...current,
        accountId: preferred.id,
        accountGeneration: preferred.authIdentityGeneration,
      };
    });
  }, [accounts, accountServices, bundlesStatus, copied, persisted, initialAccountId, initialFamilyId,
    credentialProfile?.credentialPolicy.mode, draft.familyId, draft.accountGeneration, draft.accountId]);

  useEffect(() => {
    if (initialSection === "repair") {
      focusWhenRendered(editorRef.current, repairReason ? "bundle-repair-reason" : "bundle-card-repair", "start", bundleValidationFieldId({ field: "account" }));
    } else if (initialSection === "usageKey") {
      const slot = family && usageCredentialSlots(family)[0];
      if (slot) focusWhenRendered(editorRef.current, bundleValidationFieldId({ field: "credential", slot }), "center");
    } else if (initialSection === "clients") {
      disclosures.reveal({ clients: true });
      focusWhenRendered(editorRef.current, "bundle-card-clients", "start");
    } else if (typeof initialSection === "object") {
      openShare(initialSection.operation ? undefined : "bundle-share-search");
    } else if (initialSection === "ownerOnly") {
      openShare("bundle-share-owner-only");
    } else if (initialSection === "addUser" || initialSection === "parallel") {
      openShare(initialSection === "addUser" ? "bundle-share-add" : "bundle-share-parallel-limit");
    } else if (initialSection === "quota" || initialSection === "expiry") {
      openShare(initialSection === "quota" ? "bundle-share-token-limit" : "bundle-share-expiry");
    } else if (initialSection === "share") {
      focusWhenRendered(editorRef.current, "bundle-card-share", "start");
    } else if (initialSection === "model") {
      if (!hasSharedPanel && preferredApp) disclosures.reveal({ activeApp: preferredApp });
      focusWhenRendered(
        editorRef.current,
        'bundle-panel-models [role="radiogroup"] input:checked',
        "start",
        hasSharedPanel ? "bundle-card-surfaces" : `bundle-app-${preferredApp}`,
      );
    }
  }, [initialSection]); // A link navigates once, even if the draft or a disclosure changes later.

  // A blank form is not a mistake: problems are named once the user tries it.
  const [attempted, setAttempted] = useState(false);
  useEffect(() => {
    if (validation) setAttempted(true);
  }, [validation]);
  const visibleIssues = issues.filter((issue) => !issue.quiet);
  // The radio choices block saving even while their empty-field hint is neutral.
  // A model opened from connection diagnostics keeps its existing submit validation.
  const emptyModel = visibleIssues.find((issue) => issue.quiet === false)
    ?? issues.find((issue) => issue.quiet);
  const reportIssues = persisted || attempted;
  const [pendingFamily, setPendingFamily] = useState<string>();
  const navigateToStep = (step: "family" | "connect") => {
    setCreateStep(step);
    focusWhenRendered(editorRef.current, "bundle-title", "center");
  };
  const applyFamily = (familyId: string) => {
    const next = familyById(familyId);
    if (persisted || !next) return;
    setCopied(false);
    setAttempted(false);
    setPicked(true);
    setShareAccessError(null);
    const initial = createDraftForSelectedFamily(next, existingNames);
    resetProvider(nameEdited.current ? { ...initial, name: draft.name } : initial, initial);
    setMergingPolicies(false);
    resetShare(createBundleShareDraft(undefined, true));
    setSaveError(null);
    setValidation(null);
    navigateToStep("connect");
  };
  // The type last chosen keeps its draft; only another type replaces it.
  const pickFamily = (familyId: string) => {
    if (picked && familyId === draft.familyId) navigateToStep("connect");
    else if (picked && (dirty || copied)) setPendingFamily(familyId);
    else applyFamily(familyId);
  };

  const setCardOpen = (card: ConfigCardId, open: boolean) => disclosures.remember({ [card]: open });

  function openShare(field?: string) {
    showSection("access");
    setCreateStep("connect");
    disclosures.reveal({ share: true, more: true });
    focusWhenRendered(
      editorRef.current,
      field ?? "bundle-card-share",
      field ? "center" : "start",
      "bundle-card-share",
    );
  }

  function focusIssue(issue: Pick<BundleValidationIssue, "field" | "surface" | "slot">) {
    const custom = family.endpointScope === "surface";
    const target = sectionForField(issue.field, custom);
    showSection(target);
    setCreateStep(issue.field === "family" ? "family" : "connect");
    // A collapsed card keeps its content unmounted, so opening it has to happen before
    // there is anything to scroll to.
    const card = CREATE_CARDS[target];
    const path: ProviderDisclosureValues = {};
    if (card) {
      path[card] = true;
      path.more = true;
    }
    if (target === "models") {
      setMergingPolicies(false);
      if (issue.surface) path.activeApp = issue.surface;
      else if (issue.field === "modelPolicy" || issue.field === "upstreamModel") {
        if (!hasSharedPanel) path.activeApp = draft.surfaces[0]?.app;
      }
    }
    const ownInterface = custom && target === "connection" ? issue.surface : undefined;
    if (ownInterface) {
      path.interfaceApp = ownInterface;
      if (["customBinding", "authField", "headers"].includes(issue.field))
        path[`advanced.${ownInterface}`] = true;
    }
    if (issue.field === "surfaceTestModel") path.probeOverrides = true;
    disclosures.reveal(path);
    const field = issue.field === "endpoint" && !custom ? { field: issue.field } : issue;
    focusWhenRendered(
      editorRef.current,
      issue.field === "surfaces" && !custom ? "bundle-card-surfaces" : bundleValidationFieldId(field),
      "center",
      ownInterface ? `bundle-interface-${ownInterface}` : `bundle-card-${card ?? "connection"}`,
    );
  }

  const runCheck = (probe: ProviderDraftProbe) => {
    const blocked = connectionIssue(issues);
    setValidation(blocked ?? null);
    if (blocked) focusIssue(blocked);
    else void check.run(probe);
  };
  const fixModel = (app: CoreProviderApp) => {
    const next = changeModelPolicyScope(draft, "per_app");
    setDraft({
      ...next,
      surfaces: next.surfaces.map((s) => s.app === app ? updateSurfaceModel(s, "single", "") : s),
    });
    focusIssue({ field: "upstreamModel", surface: app });
  };
  const openModels = () => {
    showSection("models");
    disclosures.reveal({
      more: true,
      surfaces: true,
      ...(!hasSharedPanel && { activeApp: preferredApp }),
    });
    focusWhenRendered(editorRef.current, "bundle-card-surfaces", "start");
  };
  const accountCheck = modelCatalogs.accountCheck(t);
  const checkAccount = () => {
    if (accountChecked || accountCheck?.message) void accountCheck?.refresh();
    setAccountChecked(true);
  };

  const [connecting, setConnecting] = useState(false);
  const limits = bundleShareLimits(shareDraft, existingShare);
  const shareUrl = existingShare?.tunnelUrl ?? existingShare?.subdomain;
  const showFamilyStep = !persisted && createStep === "family";

  const readiness = bundleReadiness(draft, visibleIssues);
  const surfaceTone = (app: CoreProviderApp) => {
    const item = readiness.surfaces.find((entry) => entry.app === app);
    return item && (reportIssues || !item.gap) ? readinessTone(item) : "off";
  };
  const selectedAccount = accounts.find(
    (account) =>
      account.id === draft.accountId &&
      (!["workbuddy_oauth", "codebuddy_oauth"].includes(account.provider) ||
        account.authIdentityGeneration === draft.accountGeneration),
  );
  // Both reauthorization and check-in must target the persisted account, never a draft rebind.
  const boundAccount =
    savedBundle?.id === draft.id &&
    savedBundle.familyId === draft.familyId &&
    !accountsQuery.isError &&
    selectedAccount
      ? savedManagedAccount(savedBundle, [selectedAccount])
      : undefined;
  // A different enabled surface may use a second account. Never change the draft to repair it.
  const repairTarget = repairAccountId && savedBundle?.id === draft.id &&
    savedBundle.familyId === draft.familyId && !accountsQuery.isError
    ? savedManagedAccount(savedBundle, accounts.filter(account => account.id === repairAccountId))
    : boundAccount;
  const boundBuddy = boundAccount?.buddy ? boundAccount : undefined;
  const clientCoverage = draftClientCoverage(draft, selectedAccount);
  const surfacesSummary = draftModelSummary(draft, t);
  const syncStatus = sync ? t("providerEdit." + sync.status) : "";
  const dismissAccessError = useCallback(() => setShareAccessError(null), [setShareAccessError]);
  const title = familyLabel(family, t);
  const loginExpired = selectedAccount?.requiresReauthorization === true;
  const accountLabel = selectedAccount
    ? [
        managedAuthAccountLabel(selectedAccount),
        // WorkBuddy reports the first billing package here, even after it is spent.
        selectedAccount.provider !== "workbuddy_oauth" && selectedAccount.subscriptionLevel,
        loginExpired && t("providerEdit.reauth"),
      ]
        .filter(Boolean)
        .join(" · ")
    : draft.accountId;
  const editIssue = emptyModel ?? validation ?? issues[0];
  const changes = providerDirty && shareDirty && t("providerEdit.unsavedBoth");
  const impacts = persisted && providerDirty ? providerChangeWarnings(baseline, draft, t) : [];
  if (shareDraft.enabled && !shareDraft.ownerOnly && shareDraft.freeAccess && (!existingShare?.freeAccess || existingShare.ownerOnly))
    impacts.push(t("providerEdit.impactPublic"));
  const custom = family.endpointScope === "surface";
  const connectionCard = (
    <FlatCardsProvider value>
      {repairReason && (
        <p id="bundle-repair-reason" role="alert" tabIndex={-1}
          className="text-sm text-destructive [overflow-wrap:anywhere]">{repairReason}</p>
      )}
      {repairTarget && (
        <AccountRepair key={JSON.stringify([repairTarget.provider, repairTarget.id, repairTarget.authIdentityGeneration])}
          bound={repairTarget} catalogError={repairTarget === boundBuddy && modelCatalogs.buddyCatalog.error} />
      )}
      <AccountServices.Provider value={accountServices}>
        <AccountLoginExpired.Provider value={loginExpired}>
          <ProviderConnectionSection
            state={state}
            duplicateName={bundles.some(item => item.id !== draft.id && item.name.trim() === draft.name.trim())}
            onNameChange={(name) => {
              nameEdited.current = true;
              setDraft(current => ({ ...current, name }));
            }}
            family={family}
            accounts={accounts}
            validationState={validationState}
            persisted={persisted}
            savedBundle={savedBundle}
            check={{ ...check, fixModel }}
            onCheck={runCheck}
            onOpenModels={openModels}
            accountCheck={accountCheck}
            onCheckAccount={checkAccount}
            surfaceTone={(surface) => surfaceTone(surface.app)}
            gap={reportIssues ? readiness.connection : null}
          />
        </AccountLoginExpired.Provider>
      </AccountServices.Provider>
    </FlatCardsProvider>
  );
  const modelsCard = (
    <ConfigCard
      id="bundle-card-surfaces"
      title={t("providerSetup.section.models")}
      icon={<Layers className="h-4 w-4 text-muted-foreground" />}
      summary={surfacesSummary}
      wrapSummary
      open={disclosures.values.surfaces === true}
      onOpenChange={(open) => {
        setCardOpen("surfaces", open);
        if (!open) setMergingPolicies(false);
      }}
    >
      <BundleModelPolicyFields
        family={family}
        draft={draft}
        setDraft={setDraft}
        validation={validation}
        catalogs={modelCatalogs}
        expandedApp={activeApp}
        onExpandApp={(app) => disclosures.remember({ activeApp: app })}
        onRevealApp={(app) => disclosures.reveal({ activeApp: app })}
        merging={mergingPolicies}
        onMergeChange={setMergingPolicies}
        renderStatus={(app) => <StatusDot tone={surfaceTone(app)} />}
        onProviderToggle={custom ? undefined : (surface, enabled) => updateSurface({ ...surface, enabled })}
        renderDetails={(surface) => surface.runtime && <SurfaceRuntimeDetails surface={surface} />}
      />
    </ConfigCard>
  );
  const accessCards = (
    <div className="min-w-0 space-y-3">
      {tenant && (publishError || sync?.status === "pending" || sync?.status === "rejected") ? (
        <TenantPublishError detail={publishError || sync?.message || sync?.code}
          disabled={saving || mergingPolicies || shareUnavailable || shareConflict} retry={() => void submit()} />
      ) : (sync?.status === "pending" || sync?.status === "rejected") && (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 text-sm text-warning [overflow-wrap:anywhere]"
        >
          {syncStatus} {shareAccessError ?? sync.message}
          <Button type="button" size="sm" variant="outline" onClick={() => void sharesQuery.refetch()}>
            {t("providerEdit.refresh")}
          </Button>
        </div>
      )}
      <fieldset disabled={saving || shareUnavailable} className="min-w-0">
        {connecting && existingShare && (
          <ShareConnectionDialog
            share={existingShare}
            bundle={savedBundle}
            navigation={navigation}
            onOpenShareSettings={onOpenShareSettings && (() => {
              setConnecting(false);
              closeGuard.requestLeave(onOpenShareSettings);
            })}
            close={() => setConnecting(false)}
          />
        )}
        <ProviderShareSection
          bundleId={savedBundle?.id}
          initialOperation={typeof initialSection === "object" ? initialSection.operation : undefined}
          initialEmail={typeof initialSection === "object" ? initialSection.email : undefined}
          limits={limits}
          onConnect={!shareDirty && canConnect(existingShare) ? () => setConnecting(true) : undefined}
          syncStatus={
            shareUnavailable
              ? t(sharesQuery.isError ? "providerEdit.shareLoadFailed" : "providerEdit.shareLoading")
              : syncStatus
          }
          loading={shareUnavailable && !sharesQuery.data}
          draft={shareDraft}
          grokMedia={grokDriverOptions}
          onChange={setShareDraft}
          ownerEmail={ownerEmail}
          shareUrl={shareUrl}
          existingShare={existingShare}
          subdomainError={subdomainError}
          disabled={saving || shareUnavailable}
          accessError={shareAccessError}
          onAccessErrorDismiss={dismissAccessError}
        />
      </fieldset>
    </div>
  );
  const clientsCard = (
    <ConfigCard
      id="bundle-card-clients"
      title={t("providerBundle.cardClients")}
      icon={<Bot className="h-4 w-4 text-muted-foreground" />}
      summary={<BundleClientSummary coverage={clientCoverage} />}
      wrapSummary
      open={disclosures.values.clients === true}
      onOpenChange={(open) => setCardOpen("clients", open)}
    >
      <p className="mb-3 text-xs text-muted-foreground">{t("providerEdit.clientHint")}</p>
      {disclosures.values.clients === true && (
        <BundleClientsPanel coverage={clientCoverage} bundleId={savedBundle?.id} />
      )}
    </ConfigCard>
  );
  const healthCards = (
    <>
      {draft.surfaces.map((surface) => {
        const { app } = surface;
        const blocked = excludedProbeModel(draft, app, healthCheckConfig?.testModels[app]);
        if (!blocked) return null;
        const policy = effectiveSurfacePolicy(draft, surface);
        const filter = normalizeRequestFilter(policy?.requestFilter);
        const allowed = filter?.mode === "allowlist" ? filter.models[0] : undefined;
        return (
          <div key={app} className="flex flex-wrap items-center gap-2 text-sm text-amber-700 dark:text-amber-400">
            {t("providerBundle.probeExcluded", { app: APP_LABELS[app], model: blocked })}
            {allowed ? (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() =>
                  setDraft((current) => ({
                    ...current,
                    surfaceTestModels: { ...current.surfaceTestModels, [app]: allowed },
                  }))
                }
              >
                {t("providerBundle.probeUse", { model: allowed })}
              </Button>
            ) : (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={() => focusIssue({ field: "surfaceTestModel", surface: app })}
              >
                {t("providerBundle.testModel")}
              </Button>
            )}
          </div>
        );
      })}
      <ProviderDiagnosticsSection
        state={state}
        healthCheckConfig={healthCheckConfig}
        savedBundle={savedBundle}
        modelCatalogs={modelCatalogs}
        enabledTestApps={enabledTestApps}
      />
    </>
  );
  const basicsCard = (
    <ConfigCard
      icon={<NotebookPen className="h-4 w-4 text-muted-foreground" />}
      id="bundle-card-identity"
      title={t(websiteEditable ? "providerSetup.basics" : "serverProviderForm.basic.notes")}
      summary={[websiteEditable && draft.websiteUrl, draft.notes].filter(Boolean).join(" · ")}
      open={disclosures.values.identity === true}
      onOpenChange={(open) => setCardOpen("identity", open)}
    >
      <div className="space-y-4">
        {websiteEditable && (
          <div className="space-y-1.5">
            <Label htmlFor="bundle-field-website">{t("serverProviderForm.basic.website")}</Label>
            <Input
              id="bundle-field-website"
              type="url"
              value={draft.websiteUrl}
              onChange={(event) => setDraft({ ...draft, websiteUrl: event.target.value })}
            />
          </div>
        )}
        <div className="space-y-1.5">
          <Label className={websiteEditable ? undefined : "sr-only"} htmlFor="bundle-field-notes">
            {t("serverProviderForm.basic.notes")}
          </Label>
          <Textarea
            id="bundle-field-notes"
            rows={2}
            value={draft.notes}
            onChange={(event) => setDraft({ ...draft, notes: event.target.value })}
          />
        </div>
      </div>
    </ConfigCard>
  );
  const timeoutsCard = (
    <ProviderTimeoutsCard state={state} validationState={validationState} requestDefaults={requestDefaults} />
  );
  const featureCards = (
    <>
      <ProviderFeaturesSection
        globalProbe={healthCheckConfig?.testModels.codex}
        state={state}
        providerId={savedBundle?.surfaces.codex?.provider.id}
        revision={savedBundle?.surfaces.codex?.revision}
        driverModels={
          driverMenu?.status === "ready"
            ? driverMenu.apps.codex?.fixed?.map((row) => row.upstreamModel)
            : undefined
        }
        codexDriverOptions={codexDriverOptions}
        grokDriverOptions={grokDriverOptions}
      />
      {draft.familyId === "family.openai_api_key" ? (
        <OpenAiApiAccount
          resource={
            persisted && savedBundle?.id === draft.id && savedBundle?.familyId === draft.familyId
              ? savedBundle.surfaces.codex
              : undefined
          }
          changed={Object.values(draft.secrets).some((secret) => !!secret.value.trim() || secret.clear)}
        />
      ) : draft.familyId === "family.workbuddy_oauth" ? (
        <WorkBuddyAccountOps
          bound={boundBuddy}
          loading={accountsQuery.isPending}
          bindingUnavailable={!!draft.accountId && !selectedAccount}
          reload={accountsQuery.isError ? () => void accountsQuery.refetch() : undefined}
        />
      ) : boundBuddy?.provider === "codebuddy_oauth" &&
        boundBuddy.buddy?.site === "intl" &&
        boundBuddy.buddy.checkinGuide === true ? (
        <CodeBuddyAccountOps
          key={JSON.stringify([boundBuddy.id, boundBuddy.authIdentityGeneration])}
          bound={boundBuddy}
          catalogError={modelCatalogs.buddyCatalog.error}
        />
      ) : draft.familyId === "family.claude_oauth" ? (
        <ProviderAccountOpsCard
          summary={t("claudeReset.title")}
          accountLabel={
            claudeTarget && selectedAccount ? managedAuthAccountLabel(selectedAccount) : undefined
          }
        >
          {claudeTarget &&
          !accountsQuery.isError &&
          selectedAccount?.provider === "claude_oauth" &&
          selectedAccount.authIdentityGeneration === claudeTarget.authIdentityGeneration ? (
            selectedAccount.requiresReauthorization || selectedAccount.limitResetsSupported === false ? (
              <p className="text-sm text-muted-foreground">{t("claudeReset.unsupported")}</p>
            ) : (
              <ClaudeLimitResetPanel
                key={JSON.stringify(claudeTarget)}
                target={claudeTarget}
                accountLabel={managedAuthAccountLabel(selectedAccount)}
              />
            )
          ) : (
            <p className="text-sm text-muted-foreground">{t("claudeReset.saveFirst")}</p>
          )}
        </ProviderAccountOpsCard>
      ) : codexControlTarget ? (
        <ProviderAccountOpsCard
          summary={t("providerBundle.cardAccountOpsSummary")}
          accountLabel={
            codexControlAccount ? managedAuthAccountLabel(codexControlAccount) : codexControlTarget.accountId
          }
        >
          <CodexBankedResetPanel
            accountId={codexControlTarget.accountId}
            providerId={codexControlTarget.providerId}
            expectedRevision={codexControlTarget.expectedRevision}
            workspaceId={codexControlWorkspaceId}
          />
          <CodexReferralPanel
            key={JSON.stringify(codexControlTarget)}
            providerId={codexControlTarget.providerId}
            expectedRevision={codexControlTarget.expectedRevision}
          />
        </ProviderAccountOpsCard>
      ) : null}
    </>
  );
  const sectionContent: Record<EditorSection, ReactNode> = {
    connection: connectionCard,
    models: <FlatCardsProvider value>{modelsCard}</FlatCardsProvider>,
    access: (
      <>
        <FlatCardsProvider value>{accessCards}</FlatCardsProvider>
        {clientsCard}
      </>
    ),
    health: <FlatCardsProvider value>{healthCards}</FlatCardsProvider>,
    advanced: (
      <>
        {featureCards}
        <FlatCardsProvider value>
          {basicsCard}
          {timeoutsCard}
        </FlatCardsProvider>
      </>
    ),
  };
  const issueTone = (target: EditorSection): ReadinessTone | undefined =>
    visibleIssues.some((issue) => sectionForField(issue.field, custom) === target) ? "gap" : undefined;
  const probeBlocked = draft.surfaces.some(({ app }) =>
    excludedProbeModel(draft, app, healthCheckConfig?.testModels[app]),
  );
  const sections: Record<EditorSection, EditorSectionState> = {
    connection: {
      tone: issueTone("connection") ?? (loginExpired || interfaceConflict(draft) ? "warn" : "ready"),
      summary: accountLabel || endpointHost((draft.shared ?? draft).endpoint) || undefined,
    },
    models: { tone: issueTone("models") ?? "ready", summary: surfacesSummary },
    access: {
      tone:
        limits.saved.stopped || shareConflict || subdomainError || shareAccessError || sync?.status === "rejected"
          ? "gap"
          : sync?.status === "pending" || shareSavePending
            ? "warn"
            : existingShare?.status === "active"
              ? "ready"
              : "off",
      summary: shareUnavailable
        ? undefined
        : !shareDraft.baseline
          ? t("providerEdit.noShare")
          : !shareDraft.enabled
            ? t("providerEdit.paused")
            : t(shareAccessSummary(shareDraft)),
    },
    health: {
      tone:
        issueTone("health") ??
        (probeBlocked || health?.status === "degraded" || health?.confirmation_pending
          ? "warn"
          : health?.status === "healthy"
            ? "ready"
            : health?.status === "unhealthy"
              ? "gap"
              : "off"),
      summary:
        health?.probe_support === "unsupported"
          ? t("health.unsupported")
          : health?.status === "healthy"
            ? t("health.operational")
            : health?.status === "degraded"
              ? t("health.degraded")
              : health?.status === "unhealthy"
                ? t(health.confirmation_pending ? "health.confirmationPending" : "health.unavailable")
                : t("health.notChecked"),
    },
    advanced: { tone: issueTone("advanced") ?? "off" },
  };
  const more = disclosures.values.more === true;
  const form = (
    <fieldset
      ref={editorRef}
      disabled={saving}
      className={cn(
        "mx-auto flex w-full min-w-0 flex-col gap-4 border-0 p-0 [&_input:focus]:ring-inset [&_textarea:focus]:ring-inset [&_button:focus-visible]:ring-inset [&_button:focus-visible]:ring-offset-0",
        persisted || showFamilyStep ? "max-w-5xl" : "max-w-3xl",
      )}
    >
      <div className="flex items-center gap-3">
        <Button
          type="button"
          size="icon"
          variant="outline"
          onClick={closeGuard.requestClose}
          title={t("common.back")}
        >
          <ArrowLeft className="h-4 w-4" />
        </Button>
        {!showFamilyStep && (
          <ProviderIconControl
            compact
            icon={resolveBundleIcon(draft.familyId, draft.icon)}
            iconColor={draft.iconColor}
            providerName={draft.name}
            onChange={(icon, iconColor) => setDraft((current) => ({ ...current, icon, iconColor }))}
          />
        )}
        <div className="min-w-0 flex-1">
          <h1
            id="bundle-title"
            tabIndex={-1}
            className="scroll-mt-24 truncate text-lg font-semibold focus-visible:outline-none"
            title={showFamilyStep ? undefined : draft.name}
          >
            {showFamilyStep ? t(tenant ? "provider.tenantTitle" : "providerBundle.create") : draft.name.trim() || title}
          </h1>
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
            <span className={showFamilyStep ? "break-words" : "truncate"}>
              {showFamilyStep
                ? t(tenant ? "provider.tenantHint" : "providerSetup.pickHint")
                : draft.name.trim() && draft.name.trim() !== title
                  ? title
                  : t(persisted ? "providerBundle.edit" : tenant ? "provider.tenantTitle" : "providerBundle.create")}
            </span>
            {!showFamilyStep && !websiteEditable && /^https?:\/\//i.test(draft.websiteUrl) && (
              <a
                className="max-w-full truncate underline underline-offset-2 focus-visible:outline-offset-[-2px]"
                target="_blank"
                rel="noopener noreferrer"
                href={draft.websiteUrl}
              >
                {draft.websiteUrl}
              </a>
            )}
            {!showFamilyStep && accountLabel && (
              <span className="truncate" title={accountLabel}>
                {accountLabel}
              </span>
            )}
            {dirty && !showFamilyStep && <Badge variant="outline">{t("providerBundle.unsaved")}</Badge>}
          </div>
        </div>
        {!persisted && !showFamilyStep && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="shrink-0"
            onClick={() => navigateToStep("family")}
          >
            <ArrowLeftRight className="h-4 w-4 sm:mr-1.5" />
            <span className="sr-only sm:not-sr-only">{t("providerSetup.changeType")}</span>
          </Button>
        )}
      </div>

      {persisted ? (
        <div className="grid min-w-0 grid-cols-1 gap-4 md:grid-cols-[11.5rem_minmax(0,1fr)] md:gap-6">
          <EditorSectionNav
            current={section}
            sections={sections}
            onSelect={(next) => {
              if (!mergingPolicies) showSection(next);
            }}
          />
          <div className="min-w-0">
            {EDITOR_SECTIONS.filter((item) => visited.has(item)).map((item) => (
              <div
                key={item}
                id={"bundle-panel-" + item}
                role="tabpanel"
                aria-labelledby={"bundle-nav-" + item}
                hidden={item !== section}
                className="min-w-0 space-y-4"
              >
                <SectionVisible.Provider value={item === section}>
                  {sectionContent[item]}
                </SectionVisible.Provider>
              </div>
            ))}
          </div>
        </div>
      ) : showFamilyStep ? (
        <div id="bundle-section-family">
          <FamilyPicker selectedFamilyId={picked ? draft.familyId : undefined} onSelect={pickFamily}
            idleAccounts={bundlesStatus === "success" && !accountsQuery.isError ? accountsQuery.data?.filter(
              account => !account.requiresReauthorization && !servicesUsingAccounts(bundles, [account]).length,
            ) : undefined} />
        </div>
      ) : (
        <div id="bundle-section-connect" className="min-w-0 space-y-4">
          {copied && (
            <p className="text-xs text-muted-foreground">
              {t(
                credentialProfile?.credentialPolicy.mode === "managed_account"
                  ? "providerEdit.copyManaged"
                  : "providerEdit.copyManual",
              )}
            </p>
          )}
          {connectionCard}
          {modelRequired && <FlatCardsProvider value>{modelsCard}</FlatCardsProvider>}
          <Collapsible open={more} onOpenChange={(open) => disclosures.remember({ more: open })}>
            <CollapsibleTrigger asChild>
              <button
                type="button"
                id="bundle-more"
                className="flex w-full items-center gap-2 rounded-md px-1 py-2 text-left text-sm font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <ChevronRight
                  className={cn("h-4 w-4 text-muted-foreground transition-transform", more && "rotate-90")}
                />
                {t("providerSetup.more")}
                <span className="min-w-0 truncate text-xs font-normal text-muted-foreground">
                  {t("providerSetup.moreHint")}
                </span>
              </button>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <div className="space-y-3 pt-2">
                {!modelRequired && modelsCard}
                {accessCards}
                {clientsCard}
                {healthCards}
                {featureCards}
                {basicsCard}
                {timeoutsCard}
              </div>
            </CollapsibleContent>
          </Collapsible>
        </div>
      )}

      {/* Both keep Save disabled, so they show in every section. */}
      {shareUnavailable && (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 px-3 py-2.5 text-sm"
        >
          {t(sharesQuery.isError ? "providerEdit.shareLoadFailed" : "providerEdit.shareLoading")}
          {sharesQuery.isError && (
            <Button type="button" variant="outline" onClick={() => void sharesQuery.refetch()}>
              {t("providerEdit.refresh")}
            </Button>
          )}
        </div>
      )}
      {shareConflict ? (
        <div
          role="alert"
          className="flex flex-wrap items-center gap-3 rounded-md border border-warning/30 bg-warning/10 px-3 py-2.5 text-sm"
        >
          <span>{t("share.userLimit.remoteChanged")}</span>
          <Button
            type="button"
            variant="outline"
            disabled={saving}
            onClick={() => {
              const next = createBundleShareDraft(existingShare);
              resetShare(next);
              dismissAccessError();
              setSaveError(null);
            }}
          >
            {t("share.userLimit.reloadShare")}
          </Button>
        </div>
      ) : null}
      {!showFamilyStep && impacts.length > 0 && (
        <div className="space-y-1 rounded-md border border-amber-500/60 bg-amber-500/10 p-3 text-sm [overflow-wrap:anywhere]">
          <strong>{t("providerEdit.impact")}</strong>
          {impacts.map((item, index) => (
            <p key={index}>{item}</p>
          ))}
        </div>
      )}
      {saveError && (
        <div
          role="alert"
          className="rounded-md border border-destructive/50 bg-destructive/5 p-3 text-sm text-destructive [overflow-wrap:anywhere]"
        >
          {saveError}
        </div>
      )}
      <div className="sticky bottom-0 z-20 flex flex-wrap items-center justify-end gap-2 border-t bg-background/95 py-3 backdrop-blur">
        <div className="mr-auto min-w-0 basis-full text-xs text-muted-foreground sm:flex-1 sm:basis-auto">
          <span role="status">
            {stage
              ? t("providerEdit.saving_" + stage)
              : shareSavePending
                ? t("providerEdit.sharePending")
                : persisted && changes}
          </span>
          {!saving && !showFamilyStep && (reportIssues || emptyModel) && editIssue && (
            <button
              type="button"
              id="bundle-issue"
              className={cn(
                "ml-1 max-w-full text-left align-middle [overflow-wrap:anywhere] underline underline-offset-2 focus-visible:outline-offset-[-2px]",
                !editIssue.quiet && "text-destructive",
              )}
              onClick={() => {
                if (editIssue.quiet) {
                  const target = editIssue.surface ? draft.surfaces.find((s) => s.app === editIssue.surface) : draft;
                  if (target) {
                    const patch = editIssue.field === "upstreamModel"
                      ? { showEmptyModelError: true }
                      : { requestFilter: { ...target.requestFilter!, showEmptyError: true } };
                    if ("app" in target) updateSurface({ ...target, ...patch });
                    else setDraft({ ...draft, ...patch });
                  }
                }
                setValidation(editIssue);
                focusIssue(editIssue);
              }}
            >
              {t("providerEdit.issues", { count: issues.length || 1 })} · {validationMessage(editIssue)}
            </button>
          )}
        </div>
        {!persisted && !showFamilyStep && (
          <span className="text-xs text-muted-foreground">
            {t(
              shareDraft.ownerOnly
                ? "share.ownerOnly.summary"
                : shareDraft.freeAccess
                  ? "providerEdit.impactPublic"
                  : !Object.keys(shareDraft.userGrants).length
                    ? "bundleActions.personalHint"
                    : "providerBundle.stepShare",
            )}
          </span>
        )}
        <Button type="button" variant="outline" onClick={closeGuard.requestClose} disabled={saving}>
          {t("common.cancel")}
        </Button>
        {!showFamilyStep && (
          <Button
            type="button"
            onClick={() => void submit()}
            disabled={
              saving ||
              mergingPolicies ||
              !!emptyModel ||
              shareUnavailable ||
              shareConflict ||
              (persisted && !dirty && sync?.status !== "rejected")
            }
          >
            {saving ? (
              <LoaderCircle className="mr-2 h-4 w-4 animate-spin" />
            ) : (
              <Save className="mr-2 h-4 w-4" />
            )}
            {t(limits.resume ? "shareLimits.saveResume" : persisted ? "common.save" : "bundleActions.saveConnect")}
          </Button>
        )}
      </div>
      <ConfirmDialog
        isOpen={!!pendingFamily}
        title={t("providerEdit.switchTitle")}
        message={t("providerEdit.switchMessage")}
        confirmText={t("providerEdit.switchConfirm")}
        cancelText={t("provider.unsavedChanges.keepEditing")}
        variant="destructive"
        zIndex="top"
        onCancel={() => setPendingFamily(undefined)}
        onConfirm={() => {
          if (pendingFamily) applyFamily(pendingFamily);
          setPendingFamily(undefined);
        }}
      />
      <ConfirmDialog
        isOpen={saveConfirmation !== null}
        {...saveDialogText(shownConfirmation, t)}
        confirmText={t(shownConfirmation?.market ? "providerBundle.marketEdit.save" : "providerBundle.rebindConfirm")}
        cancelText={t(shownConfirmation?.market ? "provider.unsavedChanges.keepEditing" : "common.cancel")}
        confirmDisabled={saving}
        variant="info"
        zIndex="top"
        onConfirm={() => (saveConfirmation ? submit(saveConfirmation) : undefined)}
        onCancel={() => setSaveConfirmation(null)}
      />
      <ConfirmDialog
        isOpen={closeGuard.confirmOpen}
        title={t("provider.unsavedChanges.title")}
        message={t("provider.unsavedChanges.editMessage")}
        confirmText={t("provider.unsavedChanges.discard")}
        cancelText={t("provider.unsavedChanges.keepEditing")}
        variant="destructive"
        zIndex="top"
        onConfirm={closeGuard.discardAndClose}
        onCancel={closeGuard.keepEditing}
      />
    </fieldset>
  );
  return <ProviderDisclosures.Provider value={disclosures}>{form}</ProviderDisclosures.Provider>;
}
