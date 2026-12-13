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
import { type BundleSurfaceEditorDraft } from "./bundleDraft";
import { ConfigCard } from "./ConfigCard";

export function ProviderFeaturesSection({
  state,
  providerId,
  codexDriverOptions,
  grokDriverOptions,
}: {
  providerId?: string;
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

  const enabledFeatureCount = [
    "traeToolSimulationEnabled",
    "codexFastMode",
    "codexImageGenerationEnabled",
    "codexChatImageAutoInject",
    "codexWebsocketEnabled",
    "grokImageGenerationEnabled",
    "grokImageEditEnabled",
    "grokVideoGenerationEnabled",
  ].filter((key) =>
    draft.surfaces.some((surface) =>
      key === "codexFastMode"
        ? surface.driverOptions.codexServiceTier
          ? surface.driverOptions.codexServiceTier !== "standard"
          : surface.driverOptions.codexFastMode === true
        : surface.driverOptions[key as keyof BundleSurfaceEditorDraft["driverOptions"]] === true,
    ),
  ).length;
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
                values={{
                  codexServiceTier:
                    draft.surfaces.find((surface) => surface.driverOptions.codexServiceTier)?.driverOptions
                      .codexServiceTier ??
                    (draft.surfaces.some((surface) => surface.driverOptions.codexFastMode === true)
                      ? "priority"
                      : "standard"),
                  codexImageGenerationEnabled: draft.surfaces.some(
                    (surface) => surface.driverOptions.codexImageGenerationEnabled === true,
                  ),
                  codexChatImageAutoInject: draft.surfaces.some(
                    (surface) => surface.driverOptions.codexChatImageAutoInject === true,
                  ),
                  codexImageResponsesModel:
                    draft.surfaces.find((surface) => surface.driverOptions.codexImageResponsesModel)
                      ?.driverOptions.codexImageResponsesModel ?? "",
                  codexImageTransport:
                    draft.surfaces.find((surface) => surface.driverOptions.codexImageTransport)?.driverOptions
                      .codexImageTransport ?? "responses",
                  codexWebsocketEnabled: draft.surfaces.some(
                    (surface) => surface.driverOptions.codexWebsocketEnabled === true,
                  ),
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
