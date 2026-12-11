import { useState, type Dispatch, type SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import { ArrowRightLeft, Target } from "lucide-react";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import type { SavedModelScope } from "@/lib/api/providers";
import { cn } from "@/lib/utils";
import { profileById, type CoreProviderApp, type ProviderFamilySpec } from "@/server/providerRegistry";
import { BuddyReasoningNotice, type BuddyModelCatalogControl } from "./BuddyModelSelector";
import type { DevinModelCatalogControl } from "./DevinModelSelector";
import type { OAuthModelInputCatalog } from "./OAuthModelSelector";
import type { ZenModelCatalogControl } from "./ZenModelSelector";
import { UpstreamModelInput } from "./UpstreamModelInput";
import { RequestModelFilterEditor } from "./RequestModelFilterEditor";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { bundleValidationFieldId, matchesBundleValidationIssue } from "./bundleValidation";
import {
  changeModelPolicyScope, defaultUpstreamModelForFamily, modelPoliciesForFamily, modelPoliciesForSurface, normalizeRequestFilter,
  perAppModelPoliciesDiffer, requiresPerAppModelPolicy, supportsPerAppModelPolicy, updateBundleModel, updateSurfaceModel,
  type BundleSurfaceEditorDraft, type BundleValidationIssue, type ProviderBundleEditorDraft,
} from "./bundleDraft";
import type { useBundleModelCatalogs } from "./useBundleModelCatalogs";

function modelFieldErrorClass(invalid: boolean) {
  return invalid ? "border-destructive focus-visible:ring-destructive" : "";
}

/**
 * One App's model decision on one line. Used both for the per-App scope and for the
 * Profile-fixed Surfaces in global scope, so the two read as the same kind of thing.
 */
function SurfaceModelRow({
  requestCandidates,
  savedScopes,
  catalog,
  devinCatalog,
  zenCatalog,
  oauthCatalog,
  surface,
  validation,
  onChange,
}: {
  requestCandidates?: string[];
  savedScopes?: SavedModelScope[];
  catalog?: BuddyModelCatalogControl;
  devinCatalog?: DevinModelCatalogControl;
  zenCatalog?: ZenModelCatalogControl;
  oauthCatalog?: OAuthModelInputCatalog;
  surface: BundleSurfaceEditorDraft;
  validation: BundleValidationIssue | null;
  onChange: (surface: BundleSurfaceEditorDraft) => void;
}) {
  const { t } = useTranslation();
  const profile = profileById(surface.profileId);
  if (!profile) return null;
  const allowedModelPolicies = modelPoliciesForSurface(surface);
  const configurable = allowedModelPolicies.length > 1;
  return (
    <div className="grid items-center gap-2 border-t py-2.5 first:border-t-0 sm:grid-cols-[minmax(0,7rem)_minmax(0,1fr)]">
      <div className="flex min-w-0 items-center gap-2">
        <AppLogo app={surface.app} size={15} muted={!surface.enabled} />
        <span
          className={cn(
            "truncate text-sm",
            !surface.enabled && "text-muted-foreground",
          )}
        >
          {APP_LABELS[surface.app]}
        </span>
      </div>
      {configurable ? (
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Tabs
            value={surface.modelPolicy}
            onValueChange={(value) => {
              if (value !== "single" && value !== "passthrough") return;
              if (!allowedModelPolicies.includes(value)) return;
              onChange(
                updateSurfaceModel(
                  surface,
                  value,
                  value === "single" && !surface.upstreamModel.trim()
                    ? (profile.defaultUpstreamModel ?? "")
                    : surface.upstreamModel,
                ),
              );
            }}
          >
            <TabsList className="h-9 gap-1 border bg-muted/40 p-1">
              {allowedModelPolicies.map((policy) => (
                <TabsTrigger
                  key={policy}
                  value={policy}
                  className="h-7 min-w-0 gap-1.5 rounded-sm px-3 text-xs data-[state=active]:bg-background data-[state=active]:text-foreground"
                >
                  {policy === "single" ? (
                    <Target className="h-3.5 w-3.5 shrink-0" />
                  ) : (
                    <ArrowRightLeft className="h-3.5 w-3.5 shrink-0" />
                  )}
                  {policy === "single"
                    ? t("providerBundle.modelSingle")
                    : t("providerBundle.modelPassthrough")}
                </TabsTrigger>
              ))}
            </TabsList>
          </Tabs>
          {surface.modelPolicy === "single" ? (
            <UpstreamModelInput
              catalog={catalog}
              devinCatalog={devinCatalog}
              zenCatalog={zenCatalog}
              oauthCatalog={oauthCatalog}
              id={bundleValidationFieldId({
                code: "surfaceUpstreamModelRequired",
                field: "upstreamModel",
                message: "",
                surface: surface.app,
              })}
              aria-label={t("serverProviderForm.model.upstreamModel")}
              placeholder={profile.defaultUpstreamModel ?? undefined}
              className={cn(
                "h-9 min-w-0 flex-1 basis-48",
                modelFieldErrorClass(
                  matchesBundleValidationIssue(
                    validation,
                    "upstreamModel",
                    surface.app,
                  ),
                ),
              )}
              value={surface.upstreamModel}
              onValueChange={(value) =>
                onChange(
                  updateSurfaceModel(
                    surface,
                    surface.modelPolicy,
                    value,
                  ),
                )
              }
            />
          ) : <BuddyReasoningNotice catalog={catalog} />}
        </div>
      ) : (
        <div className="flex min-w-0 items-center gap-2 text-sm">
          <Badge variant="secondary">
            {t("providerBundle.modelProfileFixed")}
          </Badge>
          <span className="min-w-0 truncate text-muted-foreground">
            {surface.modelPolicy === "single"
              ? surface.upstreamModel
              : t("providerBundle.modelPassthrough")}
          </span>
        </div>
      )}
      {requestCandidates && surface.modelPolicy === "passthrough" &&
        <div className="sm:col-start-2"><RequestModelFilterEditor candidates={requestCandidates} savedScopes={savedScopes}
          value={surface.requestFilter} onChange={(requestFilter) => onChange({ ...surface, requestFilter })} /></div>}
    </div>
  );
}

export function BundleModelPolicyFields({ family, draft, setDraft, validation, catalogs, inlineMerge }: {
  family: ProviderFamilySpec;
  draft: ProviderBundleEditorDraft;
  setDraft: Dispatch<SetStateAction<ProviderBundleEditorDraft>>;
  validation: BundleValidationIssue | null;
  catalogs: ReturnType<typeof useBundleModelCatalogs>;
  inlineMerge?: { open: boolean; onOpenChange: (open: boolean) => void };
}) {
  const { t } = useTranslation();
  const { buddyCatalog, devinCatalog, zenCatalog, oauthCatalog, requestCandidates, requestSavedScopes } = catalogs;
  const allowedModelPolicies = modelPoliciesForFamily(family);
  const defaultSharedModel = defaultUpstreamModelForFamily(family);
  const perAppModelPolicySupported = supportsPerAppModelPolicy(family);
  const perAppModelPolicyRequired = requiresPerAppModelPolicy(family);
  const fixedModelSurfaces = draft.surfaces.filter(
    (surface) => modelPoliciesForSurface(surface).length === 1,
  );
  const globalFixedApps = draft.surfaces.filter((surface) => surface.enabled &&
    modelPoliciesForSurface(surface).includes("single")).map((surface) => surface.app);
  const requestApps = draft.surfaces.filter((surface) => modelPoliciesForSurface(surface).includes("passthrough")).map((surface) => surface.app);
  const [mergeApp, setMergeApp] = useState<CoreProviderApp>();
  const [dialogOpen, setDialogOpen] = useState(false);
  const setMergeOpen = inlineMerge?.onOpenChange ?? setDialogOpen;
  const updateSurface = (next: BundleSurfaceEditorDraft) => setDraft((current) => ({
    ...current,
    surfaces: current.surfaces.map((surface) => surface.app === next.app ? next : surface),
  }));
  const mergeOptions = draft.surfaces.map((surface, index) => {
    const filter = normalizeRequestFilter(surface.requestFilter);
    return <label key={surface.app} className="flex items-start gap-2 break-all text-sm">
      <input type="radio" name="merge-model-policy" autoFocus={inlineMerge?.open && index === 0}
        checked={surface.app === mergeApp} onChange={() => setMergeApp(surface.app)} />
      {APP_LABELS[surface.app]} · {surface.modelPolicy === "single" ? surface.upstreamModel :
        [t("providerBundle.modelPassthrough"), t("providerBundle.filter_" + (filter?.mode ?? "off")),
          filter?.models.join(", ")].filter(Boolean).join(" · ")}
    </label>;
  });
  const confirmMerge = () => {
    if (!mergeApp) return;
    setDraft((current) => changeModelPolicyScope(current, "global", mergeApp));
    setMergeOpen(false);
  };
  if (inlineMerge?.open) {
    return <fieldset className="min-w-0 space-y-3 rounded-md border p-3">
      <legend className="px-1 text-sm font-medium">{t("providerBundle.modelScopeMergeTitle")}</legend>
      <p className="text-sm text-muted-foreground">{t("providerBundle.modelScopeMergeMessage")}</p>
      <div className="grid gap-2">{mergeOptions}</div>
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" size="sm" variant="outline" onClick={() => setMergeOpen(false)}>{t("common.cancel")}</Button>
        <Button type="button" size="sm" disabled={!mergeApp} onClick={confirmMerge}>{t("providerBundle.modelScopeMergeConfirm")}</Button>
      </div>
    </fieldset>;
  }
  return (
    <>
      <div className="space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <Label className="shrink-0">
            {t("providerBundle.modelScope")}
          </Label>
          {perAppModelPolicyRequired ? (
            <Badge variant="secondary">
              {t("providerBundle.modelScopePerApp")}
            </Badge>
          ) : perAppModelPolicySupported ? (
            <Tabs
              value={draft.modelPolicyScope}
              onValueChange={(value) => {
                if (value !== "global" && value !== "per_app") return;
                if (
                  value === "global" &&
                  draft.modelPolicyScope === "per_app" &&
                  perAppModelPoliciesDiffer(draft)
                ) {
                  setMergeApp(undefined);
                  setMergeOpen(true);
                  return;
                }
                setDraft((current) =>
                  changeModelPolicyScope(current, value),
                );
              }}
            >
              <TabsList className="h-9 gap-1 border bg-muted/40 p-1">
                <TabsTrigger
                  value="global"
                  className="h-7 rounded-sm px-3 text-xs"
                >
                  {t("providerBundle.modelScopeGlobal")}
                </TabsTrigger>
                <TabsTrigger
                  value="per_app"
                  className="h-7 rounded-sm px-3 text-xs"
                >
                  {t("providerBundle.modelScopePerApp")}
                </TabsTrigger>
              </TabsList>
            </Tabs>
          ) : (
            <Badge variant="secondary">
              {t("providerBundle.modelScopeGlobal")}
            </Badge>
          )}
        </div>
        {/* One sentence about the mode you are actually in beats a paragraph
            describing both of them. */}
        <p className="text-xs text-muted-foreground">
          {draft.modelPolicyScope === "per_app"
            ? t("providerBundle.modelScopePerAppHint", {
                defaultValue: "每个应用接口各自决定使用哪个上游模型。",
              })
            : t("providerBundle.modelScopeGlobalHint", {
                defaultValue:
                  "所有可配置的应用接口共用同一个上游模型。",
              })}
        </p>

        {draft.modelPolicyScope === "global" ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              {allowedModelPolicies.length > 1 ? (
                <Tabs
                  value={draft.modelPolicy}
                  onValueChange={(value) => {
                    if (value !== "single" && value !== "passthrough")
                      return;
                    if (!allowedModelPolicies.includes(value)) return;
                    setDraft((current) =>
                      updateBundleModel(
                        current,
                        value,
                        value === "single" &&
                          !current.upstreamModel.trim()
                          ? defaultSharedModel
                          : current.upstreamModel,
                      ),
                    );
                  }}
                >
                  <TabsList className="h-9 gap-1 border bg-muted/40 p-1">
                    {allowedModelPolicies.map((policy) => (
                      <TabsTrigger
                        key={policy}
                        value={policy}
                        className="h-7 min-w-0 gap-1.5 rounded-sm px-3 text-xs data-[state=active]:bg-background data-[state=active]:text-foreground"
                      >
                        {policy === "single" ? (
                          <Target className="h-3.5 w-3.5 shrink-0" />
                        ) : (
                          <ArrowRightLeft className="h-3.5 w-3.5 shrink-0" />
                        )}
                        {policy === "single"
                          ? t("providerBundle.modelSingle")
                          : t("providerBundle.modelPassthrough")}
                      </TabsTrigger>
                    ))}
                  </TabsList>
                </Tabs>
              ) : (
                <div className="inline-flex h-9 items-center gap-2 rounded-md border bg-muted/40 px-3 text-xs font-medium">
                  {draft.modelPolicy === "single" ? (
                    <Target className="h-3.5 w-3.5" />
                  ) : (
                    <ArrowRightLeft className="h-3.5 w-3.5" />
                  )}
                  {draft.modelPolicy === "single"
                    ? t("providerBundle.modelSingle")
                    : t("providerBundle.modelPassthrough")}
                </div>
              )}
              {draft.modelPolicy === "single" ? (
                <UpstreamModelInput
                  catalog={buddyCatalog}
                  devinCatalog={devinCatalog}
                  zenCatalog={zenCatalog}
                  oauthCatalog={oauthCatalog(globalFixedApps, "fixed")}
                  id={bundleValidationFieldId({
                    code: "upstreamModelRequired",
                    field: "upstreamModel",
                    message: "",
                  })}
                  aria-label={t(
                    "serverProviderForm.model.upstreamModel",
                  )}
                  placeholder={
                    defaultSharedModel ||
                    t("serverProviderForm.model.upstreamModel")
                  }
                  className={cn(
                    "h-9 min-w-0 flex-1 basis-56",
                    modelFieldErrorClass(
                      matchesBundleValidationIssue(
                        validation,
                        "upstreamModel",
                      ),
                    ),
                  )}
                  value={draft.upstreamModel}
                  onValueChange={(value) =>
                    setDraft((current) =>
                      updateBundleModel(
                        current,
                        current.modelPolicy,
                        value,
                      ),
                    )
                  }
                />
              ) : <BuddyReasoningNotice catalog={buddyCatalog} />}
            </div>
            {draft.modelPolicy === "passthrough" && <RequestModelFilterEditor
              candidates={requestCandidates(requestApps)} savedScopes={requestSavedScopes(requestApps)}
              value={draft.requestFilter} onChange={(requestFilter) => setDraft((current) => ({ ...current, requestFilter }))} />}
            {fixedModelSurfaces.length ? (
              <div className="rounded-md border px-3">
                {fixedModelSurfaces.map((surface) => (
                  <SurfaceModelRow
                    catalog={buddyCatalog}
                    devinCatalog={devinCatalog}
                    zenCatalog={zenCatalog}
                    oauthCatalog={oauthCatalog([surface.app], "fixed")}
                    key={surface.app}
                    surface={surface}
                    validation={validation}
                    onChange={updateSurface}
                  />
                ))}
              </div>
            ) : null}
          </>
        ) : (
          /* Per App means every Surface gets a line here — one place to compare
             them, instead of one model field buried in each Surface tab. */
          <div className="rounded-md border px-3">
            {draft.surfaces.map((surface) => (
              <SurfaceModelRow requestCandidates={requestCandidates([surface.app])} savedScopes={requestSavedScopes([surface.app])}
                catalog={buddyCatalog}
                devinCatalog={devinCatalog}
                zenCatalog={zenCatalog}
                oauthCatalog={oauthCatalog([surface.app], "fixed")}
                key={surface.app}
                surface={surface}
                validation={validation}
                onChange={updateSurface}
              />
            ))}
          </div>
        )}
      </div>
      {!inlineMerge && <ConfirmDialog
        isOpen={dialogOpen}
        title={t("providerBundle.modelScopeMergeTitle")}
        message={t("providerBundle.modelScopeMergeMessage")}
        confirmDisabled={!mergeApp}
        options={<fieldset className="grid gap-2 px-6">{mergeOptions}</fieldset>}
        confirmText={t("providerBundle.modelScopeMergeConfirm")}
        cancelText={t("common.cancel")}
        variant="info"
        zIndex="top"
        onConfirm={confirmMerge}
        onCancel={() => setMergeOpen(false)}
      />}
    </>
  );
}
