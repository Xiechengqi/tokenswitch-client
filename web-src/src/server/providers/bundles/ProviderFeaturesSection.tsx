import { useTranslation } from "react-i18next";
import { SlidersHorizontal } from "lucide-react";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { driverForProfile, profileById } from "@/server/providerRegistry";
import {
  CodexFeatureOptions,
  type CodexFeatureOptionKey,
  type CodexFeatureOptionValues,
} from "@/server/providers/CodexFeatureOptions";
import { GrokFeatureOptions, type GrokFeatureOptionKey } from "@/server/providers/GrokFeatureOptions";
import { useProviderDraft } from "./useProviderDraft";
import { bundleProbeModel } from "./bundleDraft";
import { ConfigCard } from "./ConfigCard";

export function ProviderFeaturesSection({
  state,
  providerId,
  revision,
  driverModels,
  globalProbe,
  codexDriverOptions,
  grokDriverOptions,
}: {
  providerId?: string;
  revision?: number;
  driverModels?: string[];
  globalProbe?: string;
  state: ReturnType<typeof useProviderDraft>;
  codexDriverOptions: boolean;
  grokDriverOptions: boolean;
}) {
  const { t } = useTranslation();
  const { draft, setDraft } = state;
  const panel = useProviderPanel("features");
  const setDriverOption = <K extends CodexFeatureOptionKey>(key: K, checked: CodexFeatureOptionValues[K]) =>
    setDraft((current) => ({
      ...current,
      surfaces: current.surfaces.map((surface) => {
        const profile = profileById(surface.profileId);
        if (driverForProfile(profile!)?.driverId !== "oauth.openai_codex") return surface;
        return {
          ...surface,
          driverOptions: { ...surface.driverOptions, [key]: checked },
        };
      }),
    }));

  const setGrokDriverOption = (key: GrokFeatureOptionKey, checked: boolean) =>
    setDraft((current) => ({
      ...current,
      surfaces: current.surfaces.map((surface) => {
        const profile = profileById(surface.profileId);
        if (driverForProfile(profile!)?.driverId !== "oauth.grok_responses") return surface;
        return {
          ...surface,
          driverOptions: { ...surface.driverOptions, [key]: checked },
        };
      }),
    }));

  // Disabled surfaces can have unset options. Their defaults must not mask
  // an explicit opt-out on the active provider.
  const codexSurfaces = draft.surfaces.filter(({ profileId }) => {
    const profile = profileById(profileId);
    return profile && driverForProfile(profile)?.driverId === "oauth.openai_codex";
  });
  const active = codexSurfaces.filter((surface) => surface.enabled);
  const options = (active.length ? active : codexSurfaces).map((surface) => surface.driverOptions);
  const codex = active.find((surface) => surface.app === "codex");
  const policy = draft.modelPolicyScope === "global" ? draft : codex;
  const share = state.existingShare;
  const shareId = providerId && share?.bindings?.codex === providerId &&
    !state.shareDirty && !state.shareSavePending && !state.remoteChanged &&
    (!share.routerSync || share.routerSync.status === "synced") && share.status === "active"
    ? share.id : undefined;
  const primary = codex?.driverOptions ?? options[0];
  const codexImages = !!primary && (primary.codexImagesApiEnabled ?? primary.codexImageGenerationEnabled ?? true);
  const codexWebsocket = options.some((o) => o.codexWebsocketEnabled !== false);
  const codexUpstreamWebsocket = options.some((o) => o.codexUpstreamWebsocketEnabled === true);
  const chatMode = primary?.codexChatImageMode ?? (!primary || primary.codexImageGenerationEnabled === false
    ? "disabled" : primary.codexChatImageAutoInject === false ? "explicit" : "auto");
  const serviceTier = options.find((o) => o.codexServiceTier)?.codexServiceTier ??
    (options.some((o) => o.codexFastMode) ? "priority" : "standard");
  const enabledFeatureCount = [
    codexImages,
    codexWebsocket,
    codexWebsocket && codexUpstreamWebsocket,
    chatMode !== "disabled",
    serviceTier !== "standard",
    ...(["traeToolSimulationEnabled", "grokImageGenerationEnabled", "grokImageEditEnabled",
      "grokVideoGenerationEnabled"] as const)
      .map((key) => draft.surfaces.some(({ driverOptions }) => driverOptions[key])),
  ].filter(Boolean).length;
  const featuresSummary = enabledFeatureCount
    ? t("providerBundle.featuresEnabledCount", {
        defaultValue: "已开启 {{count}} 项",
        count: enabledFeatureCount,
      })
    : t("providerBundle.featuresAllOff", { defaultValue: "全部关闭" });

  return (
    <>
      {" "}
      {codexDriverOptions ||
      grokDriverOptions ||
      draft.familyId === "family.trae_raw_chat" ||
      draft.familyId === "family.trae_raw_chat_intl" ? (
        <ConfigCard
          id="bundle-card-features"
          title={t("providerBundle.cardFeatures", {
            defaultValue: "功能开关",
          })}
          icon={<SlidersHorizontal className="h-4 w-4 text-muted-foreground" />}
          summary={featuresSummary}
          open={panel.open}
          onOpenChange={panel.setOpen}
        >
          <div className="space-y-5">
            {draft.familyId === "family.trae_raw_chat" || draft.familyId === "family.trae_raw_chat_intl" ? (
              <Label className="flex items-center gap-2">
                <Checkbox
                  checked={draft.surfaces.some(
                    (surface) => surface.driverOptions.traeToolSimulationEnabled === true,
                  )}
                  onCheckedChange={(checked) =>
                    setDraft((current) => ({
                      ...current,
                      surfaces: current.surfaces.map((surface) => ({
                        ...surface,
                        driverOptions: {
                          ...surface.driverOptions,
                          traeToolSimulationEnabled: checked === true,
                        },
                      })),
                    }))
                  }
                />
                {t("traeOauth.toolSimulation", {
                  defaultValue: "启用工具提示词模拟（由模型遵从提示词生成调用）",
                })}
              </Label>
            ) : null}

            {codexDriverOptions ? (
              <CodexFeatureOptions
                providerId={codex ? providerId : undefined}
                revision={revision}
                driverModels={driverModels}
                probeModel={bundleProbeModel(draft, "codex", globalProbe).effectiveModel?.split(/[@#]/)[0]}
                dirty={state.providerDirty}
                shareId={shareId}
                fixedModel={policy?.modelPolicy === "single" ? policy.upstreamModel : undefined}
                values={{
                  codexServiceTier: serviceTier,
                  codexImagesApiEnabled: codexImages,
                  codexWebsocketEnabled: codexWebsocket,
                  codexUpstreamWebsocketEnabled: codexUpstreamWebsocket,
                  codexChatImageMode: chatMode,
                  codexImageResponsesModel:
                    primary?.codexImageResponsesModel ?? "",
                  codexImageTransport:
                    primary?.codexImageTransport ?? "responses",
                }}
                onChange={setDriverOption}
              />
            ) : null}
            {grokDriverOptions ? (
              <div className="space-y-2">
                {codexDriverOptions ? (
                  <Label>
                    {t("grokOauth.featureOptionsTitle", {
                      defaultValue: "Grok OAuth 媒体能力",
                    })}
                  </Label>
                ) : null}
                <GrokFeatureOptions
                  providerId={providerId}
                  values={{
                    grokImageGenerationEnabled: draft.surfaces.some(
                      (surface) => surface.driverOptions.grokImageGenerationEnabled === true,
                    ),
                    grokImageEditEnabled: draft.surfaces.some(
                      (surface) => surface.driverOptions.grokImageEditEnabled === true,
                    ),
                    grokVideoGenerationEnabled: draft.surfaces.some(
                      (surface) => surface.driverOptions.grokVideoGenerationEnabled === true,
                    ),
                  }}
                  onChange={setGrokDriverOption}
                />
              </div>
            ) : null}
          </div>
        </ConfigCard>
      ) : null}
    </>
  );
}
