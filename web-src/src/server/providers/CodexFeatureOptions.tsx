import { useId, useState } from "react";
import { useTranslation } from "react-i18next";

import { Check, Settings2 } from "lucide-react";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { CodexImageTests } from "./CodexImageTests";
import { FeatureToggleList, FeatureToggleRow } from "./FeatureToggleRow";
import "./codex-images.css";

export interface CodexFeatureOptionValues {
  codexServiceTier: "standard" | "priority" | "ultrafast" | "passthrough";
  codexImagesApiEnabled: boolean;
  codexChatImageMode: "disabled" | "explicit" | "auto";
  codexImageResponsesModel?: string;
  codexImageTransport?: "responses" | "images";
  codexWebsocketEnabled: boolean;
  codexUpstreamWebsocketEnabled: boolean;
}

export type CodexFeatureOptionKey = keyof CodexFeatureOptionValues;

interface CodexFeatureOptionsProps {
  providerId?: string;
  revision?: number;
  dirty?: boolean;
  shareId?: string;
  fixedModel?: string;
  probeModel?: string;
  driverModels?: string[];
  values: CodexFeatureOptionValues;
  onChange: <K extends CodexFeatureOptionKey>(key: K, value: CodexFeatureOptionValues[K]) => void;
}

function FeatureSelect<T extends string>({
  id,
  label,
  description,
  value,
  choices,
  onChange,
}: {
  id: string;
  label: string;
  description: string;
  value: T;
  choices: Record<T, string>;
  onChange: (value: T) => void;
}) {
  return (
    <div className="min-w-0 space-y-1.5 px-3 py-2.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <label htmlFor={id} className="shrink-0 whitespace-nowrap text-sm">
          {label}
        </label>
        <select
          id={id}
          className="w-auto min-w-[min(100%,9.5rem)] max-w-full rounded-md border border-input bg-background px-2 py-1 text-sm"
          aria-describedby={`${id}-description`}
          value={value}
          onChange={(event) => onChange(event.target.value as T)}
        >
          {(Object.keys(choices) as T[]).map((key) => (
            <option key={key} value={key}>
              {choices[key]}
            </option>
          ))}
        </select>
      </div>
      <p id={`${id}-description`} className="text-xs leading-5 text-muted-foreground">
        {description}
      </p>
    </div>
  );
}

export function CodexFeatureOptions({
  values,
  onChange,
  providerId,
  fixedModel,
  probeModel,
  driverModels,
  dirty,
  revision,
  shareId,
}: CodexFeatureOptionsProps) {
  const { t } = useTranslation();
  const idPrefix = useId();
  const transport = values.codexImageTransport ?? "responses";
  const [busy, setBusy] = useState(false);
  const drivers = fixedModel
    ? []
    : [...new Set(driverModels)].filter(
        (model) => !/^gpt-image-/i.test(model) && /^[a-zA-Z0-9._-]{1,128}$/.test(model),
      );

  return (
    <div className="space-y-3" key={providerId}>
      <fieldset className="min-w-0 space-y-3" disabled={busy}>
        <FeatureToggleList>
          <FeatureSelect
            id={`${idPrefix}-tier`}
            label={t("codexOauth.serviceTier")}
            description={t("codexOauth.serviceTierDescription")}
            value={values.codexServiceTier}
            choices={{
              standard: t("codexOauth.serviceTierStandard"),
              passthrough: t("codexOauth.serviceTierPassthrough"),
              priority: t("codexOauth.serviceTierPriority"),
              ultrafast: t("codexOauth.serviceTierUltrafast"),
            }}
            onChange={(tier) => onChange("codexServiceTier", tier)}
          />
          <FeatureToggleRow
            id={idPrefix + "-codexWebsocketEnabled"}
            label={t("codexOauth.websocket")}
            description={t("codexOauth.websocketDescription")}
            checked={values.codexWebsocketEnabled}
            onCheckedChange={(enabled) => onChange("codexWebsocketEnabled", enabled)}
          />
          <FeatureToggleRow
            id={idPrefix + "-codexUpstreamWebsocketEnabled"}
            label={t("codexOauth.upstreamWebsocket")}
            description={t("codexOauth.upstreamWebsocketDescription")}
            checked={values.codexWebsocketEnabled && values.codexUpstreamWebsocketEnabled}
            disabled={!values.codexWebsocketEnabled}
            onCheckedChange={(enabled) => onChange("codexUpstreamWebsocketEnabled", enabled)}
          />
        </FeatureToggleList>
        <section
          className="codex-images rounded-lg border border-border"
          aria-labelledby={idPrefix + "-settings"}
        >
          <header className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3">
            <h3 className="flex items-center gap-2 text-sm font-semibold" id={idPrefix + "-settings"}>
              <Settings2 className="size-4" aria-hidden />
              {t("codexOauth.settings")}
            </h3>
            {providerId &&
              (dirty ? (
                <span className="text-xs text-muted-foreground">{t("providerBundle.unsaved")}</span>
              ) : (
                <span className="flex items-center gap-1 text-xs text-emerald-700 dark:text-emerald-400">
                  <Check className="size-4" aria-hidden />
                  {t("codexOauth.saved")}
                </span>
              ))}
          </header>
          <div className="image-setting border-b border-border">
            <div className="flex items-center justify-between gap-2">
              <label htmlFor={idPrefix + "-codexImagesApiEnabled"} className="text-sm font-medium">
                {t("codexOauth.apiImages")}
              </label>
              <Switch
                id={idPrefix + "-codexImagesApiEnabled"}
                checked={values.codexImagesApiEnabled}
                aria-describedby={idPrefix + "-api-note"}
                onCheckedChange={(v) => onChange("codexImagesApiEnabled", v)}
              />
            </div>
            {values.codexImagesApiEnabled && (
              <>
                <label className="image-field">
                  <span>{t("codexOauth.imageTransport")}</span>
                  <select
                    id={idPrefix + "-image-transport"}
                    value={transport}
                    aria-describedby={idPrefix + "-api-note"}
                    onChange={(e) =>
                      onChange("codexImageTransport", e.target.value as "images" | "responses")
                    }
                  >
                    <option value="responses">{t("codexOauth.imageTransportResponses")}</option>
                    <option value="images">{t("codexOauth.imageTransportImages")}</option>
                  </select>
                </label>
                {transport === "responses" && (
                  <label className="image-field">
                    <span>{t("codexOauth.driver")}</span>
                    <Input
                      id={idPrefix + "-image-model"}
                      list={drivers.length ? idPrefix + "-driver-models" : undefined}
                      value={fixedModel || values.codexImageResponsesModel || ""}
                      disabled={!!fixedModel}
                      placeholder="gpt-6.2-sol"
                      maxLength={128}
                      aria-describedby={idPrefix + "-api-note"}
                      onChange={(e) => onChange("codexImageResponsesModel", e.target.value)}
                    />
                    {drivers.length > 0 && (
                      <datalist id={idPrefix + "-driver-models"}>
                        {drivers.map((model) => (
                          <option key={model} value={model} />
                        ))}
                      </datalist>
                    )}
                  </label>
                )}
              </>
            )}
            <p
              id={idPrefix + "-api-note"}
              className="col-span-full text-xs leading-5 text-muted-foreground"
            >
              {t(
                !values.codexImagesApiEnabled
                  ? "codexOauth.apiOff"
                  : transport === "images"
                    ? "codexOauth.directNote"
                    : "codexOauth.bridgeSettings",
              )}
            </p>
          </div>
          <div className="image-setting">
            <label htmlFor={idPrefix + "-chat-mode"} className="text-sm font-medium">
              {t("codexOauth.chatImages")}
            </label>
            <label className="image-field">
              <span>{t("codexOauth.trigger")}</span>
              <select
                id={idPrefix + "-chat-mode"}
                value={values.codexChatImageMode}
                aria-describedby={idPrefix + "-chat-note"}
                onChange={(e) =>
                  onChange(
                    "codexChatImageMode",
                    e.target.value as CodexFeatureOptionValues["codexChatImageMode"],
                  )
                }
              >
                <option value="disabled">{t("codexOauth.chatOff")}</option>
                <option value="explicit">{t("codexOauth.chatExplicit")}</option>
                <option value="auto">{t("codexOauth.chatImageAutoInject")}</option>
              </select>
            </label>
            <p id={idPrefix + "-chat-note"} className="text-xs leading-5 text-muted-foreground">
              {values.codexChatImageMode !== "disabled" && <span className="block break-words font-medium text-foreground">
                {t(fixedModel ? "codexOauth.chatFixed" : "codexOauth.chatThrough", { model: fixedModel || probeModel || "gpt-6.2-sol" })}
              </span>}
              {t(
                values.codexChatImageMode === "auto"
                  ? "codexOauth.chatAutoNote"
                  : values.codexChatImageMode === "explicit"
                    ? "codexOauth.chatNote"
                    : "codexOauth.offNote",
              )}
            </p>
          </div>
        </section>
      </fieldset>
      {(values.codexImagesApiEnabled || values.codexChatImageMode !== "disabled") && (
        <CodexImageTests
          key={JSON.stringify([providerId, revision, dirty, fixedModel, values])}
          providerId={providerId}
          revision={revision}
          busy={busy}
          setBusy={setBusy}
          dirty={dirty}
          fixedModel={fixedModel}
          shareId={shareId}
          values={values}
        />
      )}
    </div>
  );
}
