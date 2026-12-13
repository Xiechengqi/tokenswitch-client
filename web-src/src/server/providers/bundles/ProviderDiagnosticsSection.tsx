import { operationResource, supportsConnectivity, supportsModelTest } from "./bundleChecks";
import { ProviderHealthBadge } from "@/components/providers/ProviderHealthBadge";
import { useProviderHealth } from "@/lib/query/providerHealth";
import { providerBundleTestResource, providerBundlePrimaryResource } from "./bundleCard";
import { useModelTest } from "@/hooks/useModelTest";
import { useStreamCheck } from "@/hooks/useStreamCheck";
import { useTranslation } from "react-i18next";
import { ChevronDown, Stethoscope } from "lucide-react";
import { useBundleModelCatalogs } from "./useBundleModelCatalogs";
import { UpstreamModelInput } from "./UpstreamModelInput";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Label } from "@/components/ui/label";
import type { ProviderBundleView, ProviderHealthCheckConfig } from "@/lib/api/providers";
import { type CoreProviderApp } from "@/server/providerRegistry";
import { useProviderDraft } from "./useProviderDraft";
import { automaticBundleProbeApp, bundleProbeModel } from "./bundleDraft";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { ConfigCard } from "./ConfigCard";

function SavedChecks({ bundle, dirty }: { bundle: ProviderBundleView; dirty: boolean }) {
  const { t } = useTranslation();
  const link = operationResource(bundle, supportsConnectivity);
  const configured = providerBundleTestResource(bundle);
  const model = configured && supportsModelTest(configured) ? configured : undefined;
  const { checkProvider, isChecking } = useStreamCheck(link?.app ?? bundle.testApp);
  const modelTest = useModelTest(bundle.testApp);
  return (
    <div className="space-y-2 border-b pb-4">
      <p className="text-xs text-muted-foreground">
        {t(dirty ? "providerEdit.savedOnly" : "providerEdit.checkSaved")}
      </p>
      <div className="flex flex-wrap gap-2">
        {link && (
          <Button
            variant="outline"
            type="button"
            size="sm"
            disabled={isChecking(link.provider.id)}
            onClick={() => void checkProvider(link.provider.id, bundle.name)}
          >
            {t("provider.testLink")} · {APP_LABELS[link.app]}
          </Button>
        )}
        {model && (
          <Button
            variant="outline"
            size="sm"
            type="button"
            disabled={modelTest.isTesting(model.provider.id)}
            onClick={() =>
              void modelTest.testProvider(model.provider.id, bundle.name + " / " + APP_LABELS[model.app])
            }
          >
            {t("providerBundle.testModel")} · {APP_LABELS[model.app]}
          </Button>
        )}
        {!link && !model && <span className="text-xs">{t("health.unsupported")}</span>}
      </div>
    </div>
  );
}
export function ProviderDiagnosticsSection({
  state,
  healthCheckConfig,
  savedBundle,
  modelCatalogs,
  enabledTestApps,
}: {
  state: ReturnType<typeof useProviderDraft>;
  healthCheckConfig: ProviderHealthCheckConfig | null;
  savedBundle?: ProviderBundleView;
  modelCatalogs: ReturnType<typeof useBundleModelCatalogs>;
  enabledTestApps: CoreProviderApp[];
}) {
  const { t } = useTranslation();
  const { draft, setDraft } = state;
  const { buddyCatalog, devinCatalog, zenCatalog, oauthCatalog } = modelCatalogs;
  const panel = useProviderPanel("diagnostics");
  const overrides = useProviderPanel("probeOverrides");
  const resource =
    savedBundle && (providerBundleTestResource(savedBundle) ?? providerBundlePrimaryResource(savedBundle));
  const { data: health, isError: healthError } = useProviderHealth(
    resource?.provider.id ?? savedBundle?.id ?? "",
    resource?.app ?? savedBundle?.testApp ?? "",
  );
  const automaticProbeApp = automaticBundleProbeApp(draft.surfaces);
  const probeModel = bundleProbeModel(draft, draft.testApp, healthCheckConfig?.testModels[draft.testApp]);
  const diagnosticsSummary = automaticProbeApp
    ? [APP_LABELS[draft.testApp], probeModel.effectiveModel].filter(Boolean).join(" · ")
    : t("health.unsupported");
  const surfaceTestModelOverrides = enabledTestApps.filter(
    (app) => !bundleProbeModel(draft, app).fixedModel && draft.surfaceTestModels[app]?.trim(),
  ).length;
  return (
    <ConfigCard
      id="bundle-card-diagnostics"
      title={t("providerBundle.cardDiagnostics", {
        defaultValue: "健康检查",
      })}
      icon={<Stethoscope className="h-4 w-4 text-muted-foreground" />}
      wrapSummary
      status={health && <ProviderHealthBadge health={health} />}
      summary={[
        diagnosticsSummary,
        healthError
          ? t("providerEdit.checkUnavailable")
          : savedBundle && !health?.checked_at && t("health.notChecked"),
        health?.checked_at && new Date(Number(health.checked_at)).toLocaleString(),
        health?.latency_ms != null && t("health.latency", { value: health.latency_ms }),
      ]
        .filter(Boolean)
        .join(" · ")}
      open={panel.open}
      onOpenChange={panel.setOpen}
    >
      <div className="space-y-4">
        {savedBundle ? (
          <SavedChecks bundle={savedBundle} dirty={state.providerDirty} />
        ) : (
          <p className="text-xs text-muted-foreground">{t("providerEdit.saveToTest")}</p>
        )}
        {healthError && (
          <p role="status" className="text-xs text-muted-foreground">
            {t("providerEdit.checkUnavailable")}
          </p>
        )}
        {health?.checked_at && (
          <p className="break-all text-xs text-muted-foreground">
            {[
              new Date(Number(health.checked_at)).toLocaleString(),
              health.model,
              health.latency_ms != null && t("health.latency", { value: health.latency_ms }),
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
        )}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <Label className="shrink-0">{t("providerBundle.testApp")}</Label>
          <span className="inline-flex h-9 items-center gap-1.5 rounded-md border bg-muted/40 px-3 text-xs font-medium">
            {automaticProbeApp ? (
              <>
                <AppLogo app={automaticProbeApp} size={14} />
                {APP_LABELS[automaticProbeApp]}
              </>
            ) : (
              t("oauthModelMenu.connectivityOnly")
            )}
          </span>
        </div>
        <p className="text-xs text-muted-foreground">{t("providerBundle.automaticProbeHint")}</p>

        <div className="space-y-1.5">
          <Label htmlFor="provider-bundle-test-model">
            {t("providerBundle.providerTestModel", {
              defaultValue: "供应商默认测试模型",
            })}
          </Label>
          <UpstreamModelInput
            id="provider-bundle-test-model"
            catalog={probeModel.fixedModel ? undefined : buddyCatalog}
            devinCatalog={devinCatalog}
            oauthCatalog={
              automaticProbeApp && !probeModel.fixedModel
                ? oauthCatalog([automaticProbeApp], "test")
                : undefined
            }
            disabled={!automaticProbeApp || Boolean(probeModel.fixedModel)}
            value={probeModel.fixedModel ?? draft.testModel}
            placeholder={probeModel.defaultModel}
            className="focus:placeholder:text-transparent"
            onValueChange={(value) =>
              setDraft((current) => ({
                ...current,
                testModel: value,
              }))
            }
          />
          {/* An empty field with a grey placeholder is ambiguous — it could be a
                      default or it could be nothing. Spell the fallback out. */}
          {probeModel.fixedModel ? (
            <p className="text-xs text-muted-foreground">
              {t("providerBundle.testModelFollowsUpstreamHint", { model: probeModel.fixedModel })}
            </p>
          ) : !draft.testModel.trim() && probeModel.defaultModel ? (
            <p className="text-xs text-muted-foreground">
              {t("providerBundle.testModelDefaultHint", {
                defaultValue: "留空则使用 {{model}}",
                model: probeModel.defaultModel,
              })}
            </p>
          ) : null}
        </div>

        <Collapsible open={overrides.open} onOpenChange={overrides.setOpen}>
          <CollapsibleTrigger asChild>
            <Button type="button" variant="ghost" size="sm" className="h-8 px-2 text-xs">
              <ChevronDown className="mr-1.5 h-3.5 w-3.5" />
              {t("providerBundle.surfaceTestModelOverrides", {
                defaultValue: "App 特例",
              })}
              {surfaceTestModelOverrides ? (
                <Badge variant="secondary" className="ml-1.5">
                  {surfaceTestModelOverrides}
                </Badge>
              ) : null}
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="pt-3">
            <div className="grid gap-3 md:grid-cols-3">
              {enabledTestApps.map((app) => (
                <div key={app} className="space-y-1.5">
                  <Label
                    htmlFor={`provider-bundle-${app}-test-model`}
                    className="flex items-center gap-2 text-xs font-normal text-muted-foreground"
                  >
                    <AppLogo app={app} size={14} />
                    {APP_LABELS[app]}
                  </Label>
                  <UpstreamModelInput
                    id={`provider-bundle-${app}-test-model`}
                    catalog={bundleProbeModel(draft, app).fixedModel ? undefined : buddyCatalog}
                    devinCatalog={devinCatalog}
                    oauthCatalog={
                      bundleProbeModel(draft, app).fixedModel ? undefined : oauthCatalog([app], "test")
                    }
                    disabled={Boolean(bundleProbeModel(draft, app).fixedModel)}
                    value={bundleProbeModel(draft, app).fixedModel ?? draft.surfaceTestModels[app]}
                    placeholder={
                      bundleProbeModel(draft, app, healthCheckConfig?.testModels[app]).inheritedModel
                    }
                    className="focus:placeholder:text-transparent"
                    onValueChange={(value) =>
                      setDraft((current) => ({
                        ...current,
                        surfaceTestModels: {
                          ...current.surfaceTestModels,
                          [app]: value,
                        },
                      }))
                    }
                  />
                </div>
              ))}
            </div>
          </CollapsibleContent>
        </Collapsible>
      </div>
    </ConfigCard>
  );
}
