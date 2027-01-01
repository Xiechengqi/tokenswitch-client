import { policySummary } from "./modelPolicySummary";
import { useId, useRef, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import { ChevronRight } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { cn } from "@/lib/utils";
import {
  profileById,
  type CoreProviderApp,
  type ProviderFamilySpec,
  type ProviderModelPolicy,
} from "@/server/providerRegistry";
import { defaultSingleModel } from "@/server/providers/editor/providerDraft";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { DetailPopover } from "./DetailPopover";
import { BuddyReasoningNotice } from "./BuddyModelSelector";
import {
  effectiveSurfacePolicy,
  changeModelPolicyScope,
  defaultUpstreamModelForFamily,
  modelPoliciesForFamily,
  modelPoliciesForSurface,
  modelPolicySignature,
  perAppModelPoliciesDiffer,
  requiresPerAppModelPolicy,
  supportsPerAppModelPolicy,
  type BundleSurfaceEditorDraft,
  type BundleValidationIssue,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";
import { RequestModelFilterEditor } from "./RequestModelFilterEditor";
import { UpstreamModelInput } from "./UpstreamModelInput";
import type { useBundleModelCatalogs } from "./useBundleModelCatalogs";

type Policy = Pick<BundleSurfaceEditorDraft, "modelPolicy" | "upstreamModel" | "requestFilter" | "filterDrafts" | "showEmptyModelError">;
type Catalogs = ReturnType<typeof useBundleModelCatalogs>;
export type ShareInterfaceState = Partial<
  Record<
    CoreProviderApp,
    {
      providerId: string;
      enabled: boolean;
      locked: boolean;
      providerDisabled: boolean;
    }
  >
>;

type Props = {
  family: ProviderFamilySpec;
  draft: ProviderBundleEditorDraft;
  setDraft: Dispatch<SetStateAction<ProviderBundleEditorDraft>>;
  validation: BundleValidationIssue | null;
  catalogs: Catalogs;
  merging: boolean;
  onMergeChange: (open: boolean) => void;
  expandedApp: CoreProviderApp | null;
  onExpandApp: (app: CoreProviderApp | null) => void;
  onRevealApp?: (app: CoreProviderApp) => void;
  renderDetails?: (surface: BundleSurfaceEditorDraft) => ReactNode;
  renderStatus?: (app: CoreProviderApp) => ReactNode;
  onProviderToggle?: (surface: BundleSurfaceEditorDraft, enabled: boolean) => void;
  shareApps?: ShareInterfaceState;
  onShareToggle?: (app: CoreProviderApp, enabled: boolean) => void;
};

const tabStyle =
  "h-auto min-h-8 min-w-0 whitespace-normal rounded px-2.5 text-xs focus-visible:ring-inset focus-visible:ring-offset-0 data-[state=inactive]:enabled:opacity-100 data-[state=active]:bg-background data-[state=active]:font-semibold data-[state=active]:text-foreground";
const disclosureStyle =
  "inline-flex min-w-0 items-center gap-2 rounded px-1 py-2 text-left text-sm hover:bg-muted/50 focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring focus-visible:outline-offset-[-2px]";

export function sharedModelPolicySurfaces(draft: ProviderBundleEditorDraft) {
  return draft.modelPolicyScope === "global"
    ? draft.surfaces.filter((surface) => modelPoliciesForSurface(surface).includes("passthrough"))
    : [];
}

function ModelFields({
  policy,
  allowed,
  defaultModel,
  passthroughHint,
  app,
  fixedApps,
  requestApps,
  catalogs,
  validation,
  onChange,
}: {
  policy: Policy;
  allowed: ProviderModelPolicy[];
  defaultModel: string;
  passthroughHint?: string;
  app?: CoreProviderApp;
  fixedApps: CoreProviderApp[];
  requestApps: CoreProviderApp[];
  catalogs: Catalogs;
  validation: BundleValidationIssue | null;
  onChange: (patch: Partial<Policy>) => void;
}) {
  const { t } = useTranslation();
  const suffix = app ? "-" + app : "";
  const locked = allowed.length === 1;
  const emptyModel = !policy.upstreamModel.trim() && policy.showEmptyModelError !== undefined;
  const invalid = emptyModel ? policy.showEmptyModelError
    : validation?.field === "upstreamModel" && validation.surface === app;
  const name = useId();
  const selected = policy.modelPolicy === "single" ? "single" : policy.requestFilter?.mode ?? "all";
  const choices = [
    ["all", t("providerBundle.allPassthrough"), t("providerBundle.modelAllHint")],
    ["allowlist", t("providerBundle.filter_allowlist"), t("providerEdit.effect_allowlist")],
    ["denylist", t("providerBundle.filter_denylist"), t("providerEdit.effect_denylist")],
    ["single", t("providerBundle.modelSingle"), t("providerBundle.modelSingleHint")],
  ] as const;
  function select(next: string) {
    const current = policy.requestFilter;
    const filterDrafts = current ? { ...policy.filterDrafts, [current.mode]: current } : policy.filterDrafts;
    // Switching directly between lists starts with the selected IDs, as before.
    // After that, each choice restores its own edits, including pending text.
    const requestFilter = next === "allowlist" || next === "denylist"
      ? filterDrafts?.[next] ?? { mode: next, models: current?.models ?? [] }
      : undefined;
    onChange({
      modelPolicy: next === "single" ? "single" : "passthrough",
      upstreamModel: next === "single" && !policy.upstreamModel.trim() ? defaultModel : policy.upstreamModel,
      showEmptyModelError: next === "single" ? policy.showEmptyModelError ?? false : policy.showEmptyModelError,
      requestFilter,
      filterDrafts,
    });
  }

  if (locked && selected === "single") {
    return (
      <p className="text-sm [overflow-wrap:anywhere]">
        {t("providerBundle.modelFixedOnly", { model: policy.upstreamModel })}
      </p>
    );
  }

  const details = selected === "single" ? (
    <>
      <UpstreamModelInput
        catalog={catalogs.buddyCatalog}
        devinCatalog={catalogs.devinCatalog}
        zenCatalog={catalogs.zenCatalog}
        oauthCatalog={catalogs.oauthCatalog(fixedApps, "fixed")}
        savedScopes={catalogs.fixedSavedScopes(fixedApps)}
        checkedModels={catalogs.checkedModels(fixedApps)}
        id={"bundle-field-upstreamModel" + suffix}
        aria-invalid={invalid}
        aria-describedby={emptyModel ? name + "-required" : undefined}
        aria-label={t("serverProviderForm.model.upstreamModel")}
        placeholder={defaultModel || t("serverProviderForm.model.upstreamModel")}
        className={cn("h-9 min-w-0 focus-visible:ring-inset focus-visible:ring-offset-0", invalid && "border-destructive")}
        value={policy.upstreamModel}
        onValueChange={(upstreamModel) => onChange({
          upstreamModel,
          showEmptyModelError: !upstreamModel.trim() && (!!policy.upstreamModel.trim() || policy.showEmptyModelError),
        })}
      />
      {emptyModel && (
        <p id={name + "-required"} role={invalid ? "alert" : "status"}
          className={invalid ? "text-sm text-destructive" : "text-xs text-muted-foreground"}>
          {t("providerBundle.validation.upstreamModelRequired")}
        </p>
      )}
    </>
  ) : policy.requestFilter ? (
    <RequestModelFilterEditor
      id={"bundle-field-modelPolicy" + suffix}
      candidates={catalogs.requestCandidates(requestApps)}
      savedScopes={catalogs.requestSavedScopes(requestApps)}
      loading={catalogs.requestLoading}
      failed={catalogs.requestFailed}
      value={policy.requestFilter}
      onChange={(requestFilter) => onChange({ requestFilter })}
    />
  ) : passthroughHint && (
    <p className="text-xs text-muted-foreground">{passthroughHint}</p>
  );

  return (
    <div className="grid min-w-0 grid-cols-1 gap-2 [overflow-wrap:anywhere]">
      <fieldset role="radiogroup" aria-label={t("serverProviderForm.model.title")} className="min-w-0 space-y-1">
        {locked && <p className="text-sm text-muted-foreground">{t("providerBundle.modelRequestedOnly")}</p>}
        {choices.filter(([value]) => !locked || value !== "single").map(([value, label, hint]) => (
          <div
            key={value}
            className={cn("min-w-0 rounded-md border px-2", selected === value
              ? "border-primary/50 bg-primary/5" : "border-transparent hover:bg-muted/50")}
          >
            <label className="flex cursor-pointer items-start gap-2 py-2">
              <input
                type="radio"
                name={name}
                value={value}
                checked={selected === value}
                onChange={() => select(value)}
                className="mt-0.5 size-4 min-h-0 shrink-0 p-0 accent-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
                aria-describedby={name + value}
                aria-label={label}
              />
              <span className="min-w-0">
                <span className="block text-sm font-medium">{label}</span>
                <span id={name + value} className="block text-xs font-normal text-muted-foreground">{hint}</span>
              </span>
            </label>
            {selected === value && details && <div className="min-w-0 pb-2 sm:pl-6">{details}</div>}
          </div>
        ))}
      </fieldset>
      {selected !== "single" && catalogs.buddyCatalog?.supported && (
        <DetailPopover label={t("providerBundle.modelDetails")}>
          <BuddyReasoningNotice catalog={catalogs.buddyCatalog} />
        </DetailPopover>
      )}
    </div>
  );
}

export function BundleModelPolicyFields({
  family,
  draft,
  setDraft,
  catalogs,
  validation,
  merging,
  onMergeChange,
  expandedApp,
  onExpandApp,
  onRevealApp,
  renderDetails,
  renderStatus,
  onProviderToggle,
  shareApps,
  onShareToggle,
}: Props) {
  const { t } = useTranslation();
  const id = useId();
  const scopeControl = useRef<HTMLDivElement>(null);
  const [othersOpen, setOthersOpen] = useState(false);
  const [mergeApp, setMergeApp] = useState<CoreProviderApp>();
  const multi = draft.surfaces.length > 1;
  const global = draft.modelPolicyScope === "global";
  const bound = draft.surfaces.filter((s) => !shareApps || shareApps[s.app]);
  const others = draft.surfaces.filter((s) => shareApps && !shareApps[s.app]);
  const sharedSurfaces = sharedModelPolicySurfaces(draft);
  const shared = multi && sharedSurfaces.length > 0;
  const required = requiresPerAppModelPolicy(family);
  const custom = family.familyId === "family.custom_http";
  const passthroughHint = family.familyId === "family.openrouter" ? t("providerBundle.openRouterHint") : undefined;
  const scopeLabel = global ? "providerBundle.modelScopeGlobal" : "providerBundle.modelScopePerApp";
  const updateSurface = (app: CoreProviderApp, patch: Partial<BundleSurfaceEditorDraft>) =>
    setDraft((current) => ({
      ...current,
      surfaces: current.surfaces.map((surface) => (surface.app === app ? { ...surface, ...patch } : surface)),
    }));
  const updateShared = (patch: Partial<Policy>) => setDraft((current) => ({ ...current, ...patch }));
  const sharedFields = () => (
    <ModelFields
      policy={draft}
      allowed={modelPoliciesForFamily(family)}
      defaultModel={custom ? "" : defaultUpstreamModelForFamily(family)}
      passthroughHint={passthroughHint}
      fixedApps={sharedSurfaces
        .filter((s) => s.enabled && modelPoliciesForSurface(s).includes("single"))
        .map((s) => s.app)}
      requestApps={sharedSurfaces.map((s) => s.app)}
      validation={validation}
      catalogs={catalogs}
      onChange={updateShared}
    />
  );
  const changeScope = (value: string) => {
    if ((value !== "global" && value !== "per_app") || value === draft.modelPolicyScope) return;
    if (value === "global" && perAppModelPoliciesDiffer(draft)) {
      setMergeApp(undefined);
      onMergeChange(true);
      return;
    }
    if (value === "per_app" && !expandedApp) {
      const next = bound.find((s) => s.enabled) ?? bound[0];
      if (next) onRevealApp?.(next.app);
    }
    setDraft((current) => changeModelPolicyScope(current, value));
  };

  const mergeSource = draft.surfaces.find((s) => s.app === mergeApp);
  function finishMerge() {
    onMergeChange(false);
    requestAnimationFrame(() =>
      scopeControl.current?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus(),
    );
  }
  function row(surface: BundleSurfaceEditorDraft) {
    const { app } = surface;
    const allowed = modelPoliciesForSurface(surface);
    const usesSharedPolicy = sharedSurfaces.includes(surface);
    const followsShared = usesSharedPolicy && multi;
    const effective = effectiveSurfacePolicy(draft, surface);
    const binding = shareApps?.[app];
    const canCollapse = multi;
    const expanded = expandedApp === app || !canCollapse;
    const hasDetail = !followsShared;
    const summary = allowed.length === 1 && effective.modelPolicy === "single"
      ? t("providerBundle.modelFixedOnly", { model: effective.upstreamModel })
      : policySummary(effective, t, true);
    const panelId = id + "-" + app;
    const name = (
      <>
        <span aria-hidden="true" className="inline-flex">
          <AppLogo app={app} size={16} muted={!surface.enabled} />
        </span>
        <span>{APP_LABELS[app]} API</span>
        {renderStatus?.(app)}
      </>
    );
    return (
      <div key={app} className="min-w-0 border-t py-1">
        <div className="flex min-w-0 flex-wrap items-center gap-x-2">
          {hasDetail && canCollapse ? (
            <button
              id={"bundle-app-" + app}
              className={disclosureStyle}
              type="button"
              aria-label={APP_LABELS[app] + " API"}
              aria-expanded={expanded}
              aria-controls={panelId}
              onClick={() => onExpandApp(expanded ? null : app)}
            >
              <ChevronRight aria-hidden className={cn("h-4 w-4", expanded && "rotate-90")} />
              {name}
            </button>
          ) : (
            <span id={"bundle-app-" + app} tabIndex={-1} className="inline-flex items-center gap-2 py-2 text-sm font-medium">{name}</span>
          )}
          {renderDetails?.(surface)}
          {!followsShared && !expanded && (
            <span className="min-w-0 max-w-full truncate text-xs text-muted-foreground" title={summary}>
              {summary}
            </span>
          )}
          {(binding || onProviderToggle) && (
            <label className="ml-auto inline-flex items-center gap-2 whitespace-nowrap py-1 text-xs">
              {binding ? t("providerBundle.shareOpen") : t("providerBundle.surfaceEnabled")}
              <Switch
                id={"surface-" + app + "-enabled"}
                aria-label={
                  APP_LABELS[app] +
                  " API · " +
                  t(binding ? "providerBundle.shareOpen" : "providerBundle.surfaceEnabled")
                }
                className="focus-visible:ring-inset focus-visible:ring-offset-0"
                checked={binding ? binding.enabled : surface.enabled}
                disabled={binding?.locked}
                onCheckedChange={(enabled) => {
                  if (binding) onShareToggle?.(app, enabled);
                  else onProviderToggle?.(surface, enabled);
                }}
              />
            </label>
          )}
        </div>
        {binding?.enabled && (binding.providerDisabled || !surface.enabled) && (
          <p className="text-xs text-amber-700 dark:text-amber-400">{t("providerBundle.disabledOnClient")}</p>
        )}
        {hasDetail && expanded && (
          <div id={panelId} className="grid min-w-0 gap-3 pb-3 pt-1 sm:pl-6">
            {(usesSharedPolicy ? (
                sharedFields()
              ) : (
                <ModelFields
                  policy={effective}
                  allowed={allowed}
                  defaultModel={custom ? "" : defaultSingleModel(profileById(surface.profileId))}
                  passthroughHint={passthroughHint}
                  app={app}
                  fixedApps={[app]}
                  requestApps={[app]}
                  validation={validation}
                  catalogs={catalogs}
                  onChange={(patch) => updateSurface(app, patch)}
                />
              ))}
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="min-w-0 space-y-2">
      <h3 className="text-sm font-medium">{t("serverProviderForm.model.title")}</h3>
      {multi && (
        <div
          ref={scopeControl}
          className="flex flex-wrap items-center justify-between gap-2"
          id="bundle-field-modelScope"
          tabIndex={-1}
        >
          {required || !supportsPerAppModelPolicy(family) ? (
            <span className="text-sm">{t(scopeLabel)}</span>
          ) : (
            <Tabs className="min-w-0 max-w-full" value={draft.modelPolicyScope} onValueChange={changeScope}>
              <TabsList
                aria-label={t("providerBundle.modelScope")}
                className="h-auto max-w-full border bg-muted/40 p-0.5"
              >
                <TabsTrigger value="global" disabled={merging} className={tabStyle}>
                  {t("providerBundle.modelScopeGlobal")}
                </TabsTrigger>
                <TabsTrigger value="per_app" disabled={merging} className={tabStyle}>
                  {t("providerBundle.modelScopePerApp")}
                </TabsTrigger>
              </TabsList>
            </Tabs>
          )}
        </div>
      )}
      {merging && (
        <fieldset className="min-w-0 space-y-2 rounded-md border border-input p-3">
          <legend className="px-1 text-sm font-medium">{t("providerBundle.modelScopeMergeTitle", { count: draft.surfaces.length })}</legend>
          {draft.surfaces.map((s, index) => (
            <label key={s.app} className="model-policy-merge-option text-sm">
              <input
                type="radio"
                name={id + "-merge"}
                autoFocus={index === 0}
                checked={s.app === mergeApp}
                onChange={() => setMergeApp(s.app)}
              />
              <span>
                {APP_LABELS[s.app]} · {policySummary(s, t)}
              </span>
            </label>
          ))}
          {mergeSource && (
            <div
              aria-live="polite"
              className="min-w-0 [overflow-wrap:anywhere] text-xs text-muted-foreground"
            >
              {draft.surfaces
                .filter((s) => modelPolicySignature(s) !== modelPolicySignature(mergeSource))
                .map((s) => (
                  <p key={s.app}>
                    {t("providerBundle.mergeChange", {
                      app: APP_LABELS[s.app],
                      before: policySummary(s, t),
                      after: policySummary(mergeSource, t),
                    })}
                  </p>
                ))}
            </div>
          )}
          <div className="flex flex-wrap justify-end gap-2">
            <Button type="button" size="sm" variant="outline" onClick={finishMerge}>
              {t("common.cancel")}
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={!mergeSource}
              onClick={() => {
                setDraft((current) => changeModelPolicyScope(current, "global", mergeApp));
                finishMerge();
              }}
            >
              {t("providerBundle.modelScopeMergeConfirm")}
            </Button>
          </div>
        </fieldset>
      )}
      {!merging && (
        <>
          {shared && sharedFields()}
          <div>{bound.map(row)}</div>
          {others.length > 0 && (
            <details
              open={othersOpen || (!!validation?.surface && others.some((s) => s.app === validation.surface))}
              onToggle={(event) => setOthersOpen(event.currentTarget.open)}
            >
              <summary className="cursor-pointer rounded py-2 text-xs font-medium focus-visible:outline-offset-[-2px]">
                {t("providerBundle.otherInterfaces")}
              </summary>
              {others.map(row)}
            </details>
          )}
        </>
      )}
    </div>
  );
}
