import { useId, useState } from "react";
import { useTranslation } from "react-i18next";

import { providersApi, type CodexProbeMode, type CodexImageTest } from "@/lib/api/providers";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { FeatureToggleList, FeatureToggleRow } from "./FeatureToggleRow";

export interface CodexFeatureOptionValues {
  codexServiceTier: "standard" | "priority" | "ultrafast";
  codexImagesApiEnabled: boolean;
  codexChatImageMode: "disabled" | "explicit" | "auto";
  codexImageResponsesModel?: string;
  codexImageTransport?: "responses" | "images";
  codexWebsocketEnabled: boolean;
}

export type CodexFeatureOptionKey = keyof CodexFeatureOptionValues;

interface CodexFeatureOptionsProps {
  providerId?: string;
  fixedModel?: string;
  values: CodexFeatureOptionValues;
  onChange: <K extends CodexFeatureOptionKey>(key: K, value: CodexFeatureOptionValues[K]) => void;
}

function ImageTest({ providerId, mode }: { providerId?: string; mode: CodexProbeMode }) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<CodexImageTest>();
  const [error, setError] = useState("");
  const run = async (ticket?: string) => {
    if (!providerId || busy) return;
    setBusy(true);
    setResult(undefined);
    setError("");
    try {
      setResult(await providersApi.testCodexImage(providerId, mode, ticket));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : t("codexOauth.probeFailed"));
    } finally {
      setBusy(false);
    }
  };
  return <div aria-live="polite" className="min-w-0 space-y-2 px-3 py-2 text-xs">
    <Button type="button" size="sm" variant="outline" disabled={!providerId || busy}
      onClick={() => void run()}>{busy ? t("codexOauth.probeBusy") : t(("codexOauth.probe_" + mode) as "codexOauth.probe_chat")}</Button>
    {!providerId && <p className="text-muted-foreground">{t("codexOauth.probeSave")}</p>}
    {result && <div className="space-y-2 break-words">
      <p>{[result.model, result.imageModel].filter((v,i,a)=>a.indexOf(v)===i).join(" → ")} · {t(("codexOauth.evidence_" + result.evidence) as "codexOauth.evidence_unknown")}</p>
      {!result.active && <p>{t("codexOauth.probeTemporary")}</p>}
      {result.ticket && <>
        <p>{t("codexOauth.probeCost")}</p>
        <Button type="button" variant="outline" size="sm" onClick={() => void run(result.ticket)}>{t("codexOauth.probeRun")}</Button>
      </>}
      {result.requestId && <p className="break-all">HTTP {result.status} · {result.latencyMs} ms · {result.requestId}</p>}
      {result.ok && result.preview && <a href={result.preview} download="codex-image" className="block w-fit underline">
        <img className="mb-1 h-28 w-28 rounded border object-contain" src={result.preview} alt={t("codexOauth.probeDownload")} />
        {t("codexOauth.probeDownload")} · {result.width} × {result.height}</a>}
      {result.error && <p className="text-destructive">{t("codexOauth.probeFailed")} · {result.error}</p>}
    </div>}
    {error && <p role="alert" className="text-destructive">{error}</p>}
  </div>;
}

function FeatureSelect<T extends string>({
  id, label, description, value, choices, onChange,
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
        <label htmlFor={id} className="shrink-0 whitespace-nowrap text-sm">{label}</label>
        <select
          id={id}
          className="w-auto min-w-[min(100%,9.5rem)] max-w-full rounded-md border border-input bg-background px-2 py-1 text-sm"
          aria-describedby={`${id}-description`}
          value={value}
          onChange={(event) => onChange(event.target.value as T)}
        >
          {(Object.keys(choices) as T[]).map((key) => (
            <option key={key} value={key}>{choices[key]}</option>
          ))}
        </select>
      </div>
      <p id={`${id}-description`} className="text-xs leading-5 text-muted-foreground">
        {description}
      </p>
    </div>
  );
}

export function CodexFeatureOptions({ values, onChange, providerId, fixedModel }: CodexFeatureOptionsProps) {
  const { t } = useTranslation();
  const idPrefix = useId();
  const transport = values.codexImageTransport ?? "responses";

  return (
    <div className="space-y-3" key={providerId}>
    <FeatureToggleList>
      <FeatureSelect
        id={`${idPrefix}-tier`}
        label={t("codexOauth.serviceTier")}
        description={t("codexOauth.serviceTierDescription")}
        value={values.codexServiceTier}
        choices={{
          standard: t("codexOauth.serviceTierStandard"),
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
    </FeatureToggleList>
    <FeatureToggleList>
      <FeatureToggleRow
        id={idPrefix + "-codexImagesApiEnabled"}
        label={t("codexOauth.apiImages")}
        description={t("codexOauth.imageGenerationDescription")}
        checked={values.codexImagesApiEnabled}
        onCheckedChange={(enabled) => onChange("codexImagesApiEnabled", enabled)}
      />
      {values.codexImagesApiEnabled && (
        <>
          <FeatureSelect
            id={`${idPrefix}-image-transport`}
            label={t("codexOauth.imageTransport")}
            description={t("codexOauth.imageTransportDescription")}
            value={transport}
            choices={{
              responses: t("codexOauth.imageTransportResponses"),
              images: t("codexOauth.imageTransportImages"),
            }}
            onChange={(method) => onChange("codexImageTransport", method)}
          />
          {transport === "responses" && (
            <div className="min-w-0 space-y-1.5 px-3 py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label htmlFor={`${idPrefix}-image-model`} className="text-sm">
                  {t("codexOauth.imageResponsesModel")}
                </label>
                <Input
                  id={`${idPrefix}-image-model`}
                  className="w-52 max-w-full"
                  value={fixedModel || values.codexImageResponsesModel || ""}
                  disabled={!!fixedModel}
                  placeholder={fixedModel || "gpt-6.2-sol"}
                  maxLength={128}
                  aria-describedby={`${idPrefix}-image-model-description`}
                  onChange={(event) => onChange("codexImageResponsesModel", event.target.value)}
                />
              </div>
              <p id={`${idPrefix}-image-model-description`} className="text-xs leading-5 text-muted-foreground">
                {t("codexOauth.imageResponsesModelDescription")}
              </p>
            </div>
          )}
          <ImageTest providerId={providerId} mode="images" />
          <ImageTest providerId={providerId} mode="images-bridge" />
        </>
      )}
    </FeatureToggleList>
    <FeatureToggleList>
      <FeatureSelect
        id={idPrefix + "-chat-mode"}
        label={t("codexOauth.chatImages")}
        description={values.codexChatImageMode === "auto" ? t("codexOauth.chatAutoNote") : t("codexOauth.chatNote")}
        value={values.codexChatImageMode}
        choices={{
          disabled: t("codexOauth.chatOff"),
          explicit: t("codexOauth.chatExplicit"),
          auto: t("codexOauth.chatImageAutoInject"),
        }}
        onChange={(mode) => onChange("codexChatImageMode", mode)}
      />
      {values.codexChatImageMode !== "disabled" && <ImageTest providerId={providerId} mode="chat" />}
    </FeatureToggleList>
    </div>
  );
}
