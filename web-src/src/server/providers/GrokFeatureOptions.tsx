import { useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { Button } from "@/components/ui/button";
import {
  providersApi,
  type ProviderInferenceTestResponse,
} from "@/lib/api/providers";
import { FeatureToggleList, FeatureToggleRow } from "./FeatureToggleRow";

export interface GrokFeatureOptionValues {
  grokImageGenerationEnabled: boolean;
  grokImageEditEnabled: boolean;
  grokVideoGenerationEnabled: boolean;
}

export type GrokFeatureOptionKey = keyof GrokFeatureOptionValues;

type Operation = ProviderInferenceTestResponse["operation"];
const VOICE_CHECKS = ["voice_probe", "realtime_probe", "tts_probe", "stt_probe"] as const;

const OPTIONS = [
  [
    "grokImageGenerationEnabled",
    "image_generation",
    "图片生成",
    "允许该 Grok OAuth Provider 处理图片生成请求。",
  ],
  [
    "grokImageEditEnabled",
    "image_edit",
    "图片编辑",
    "允许该 Grok OAuth Provider 处理图片编辑请求。",
  ],
  [
    "grokVideoGenerationEnabled",
    "video_generation",
    "视频生成",
    "允许该 Grok OAuth Provider 创建并查询视频任务。",
  ],
] as const satisfies ReadonlyArray<
  readonly [
    GrokFeatureOptionKey,
    ProviderInferenceTestResponse["operation"],
    string,
    string,
  ]
>;

export function GrokFeatureOptions({
  values,
  onChange,
  providerId,
}: {
  values: GrokFeatureOptionValues;
  onChange: (key: GrokFeatureOptionKey, enabled: boolean) => void;
  providerId?: string;
}) {
  const { t } = useTranslation();
  const prefix = useId();
  const [testing, setTesting] = useState<Operation | null>(null);
  const pending = useRef(false);
  const [testResult, setTestResult] = useState<{
    providerId: string;
    operation: Operation;
    ok: boolean;
    detail: string;
  }>();
  const runTest = async (operation: Operation) => {
    if (!providerId || pending.current) return;
    pending.current = true;
    setTesting(operation);
    setTestResult(undefined);
    try {
      const result = await providersApi.testGrokMedia(providerId, operation);
      setTestResult({
        providerId,
        operation,
        ok: result.operation === operation && result.ok === true,
        detail: `HTTP ${result.statusCode} · ${result.latencyMs} ms`,
      });
    } catch {
      setTestResult({ providerId, operation, ok: false, detail: "" });
    } finally {
      pending.current = false;
      setTesting(null);
    }
  };
  const labelFor = (operation: Operation) => {
    const option = OPTIONS.find(([, op]) => op === operation);
    return option
      ? t(`grokOauth.${option[0]}`, { defaultValue: option[2] })
      : t(`grokOauth.${operation}`);
  };
  return (
    <FeatureToggleList>
      {OPTIONS.map(([key, operation, label, description]) => (
        <FeatureToggleRow
          key={key}
          id={`${prefix}-${key}`}
          label={t(`grokOauth.${key}`, { defaultValue: label })}
          description={t(`grokOauth.${key}Description`, {
            defaultValue: description,
          })}
          checked={values[key]}
          onCheckedChange={(enabled) => onChange(key, enabled)}
          action={
            providerId && values[key] ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-7 shrink-0 px-2 text-xs"
                disabled={testing !== null}
                onClick={() => void runTest(operation)}
              >
                {testing === operation
                  ? t("endpointTest.testing")
                  : t("endpointTest.testSpeed")}
              </Button>
            ) : null
          }
        />
      ))}
      {providerId ? (
        <details className="px-3 py-2 text-xs">
          <summary className="cursor-pointer font-medium">{t("grokOauth.voiceChecks")}</summary>
          <p className="my-2 leading-relaxed text-muted-foreground">
            {t("grokOauth.voiceCheckScope")}
          </p>
          <div className="flex flex-wrap gap-2">
            {VOICE_CHECKS.map((operation) => (
              <Button
                key={operation}
                type="button"
                variant="outline"
                size="sm"
                className="h-7 px-2 text-xs"
                disabled={testing !== null}
                onClick={() => void runTest(operation)}
              >
                {testing === operation ? t("endpointTest.testing") : labelFor(operation)}
              </Button>
            ))}
          </div>
        </details>
      ) : null}
      {testResult && testResult.providerId === providerId ? (
        <div role="status" className="flex flex-wrap items-center gap-2 px-3 py-2 text-xs">
          <span>{labelFor(testResult.operation)}</span>
          <span className={testResult.ok ? "font-medium" : "font-medium text-destructive"}>
            {!testResult.ok
              ? t("grokOauth.checkFailed")
              : testResult.operation === "video_generation"
                ? t("grokOauth.videoAccepted")
                : t("grokOauth.checkPassed")}
          </span>
          <span className="text-muted-foreground">{testResult.detail}</span>
        </div>
      ) : null}
    </FeatureToggleList>
  );
}
