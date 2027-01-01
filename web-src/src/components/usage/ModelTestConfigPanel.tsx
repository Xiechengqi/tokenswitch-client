import { useTranslation } from "react-i18next";
import { providersApi } from "@/lib/api/providers";
import { AdvancedSettingsForm } from "@/components/settings/AdvancedSettingsForm";

async function loadConfig() {
  const config = await providersApi.getHealthCheckConfig();
  return {
    timeoutSeconds: String(config.timeoutSeconds),
    maxRetries: String(config.maxRetries),
    degradedThresholdSeconds: String(config.degradedThresholdSeconds),
    claude: config.testModels.claude,
    codex: config.testModels.codex,
    gemini: config.testModels.gemini,
  };
}

export function ModelTestConfigPanel({ onDirtyChange }: { onDirtyChange: (dirty: boolean) => void }) {
  const { t } = useTranslation();
  const p = "settings.advanced.modelTest.";
  return (
    <AdvancedSettingsForm
      onDirtyChange={onDirtyChange}
      load={loadConfig}
      save={async values => {
        await providersApi.saveHealthCheckConfig({
          timeoutSeconds: Number(values.timeoutSeconds),
          maxRetries: Number(values.maxRetries),
          degradedThresholdSeconds: Number(values.degradedThresholdSeconds),
          testModels: { claude: values.claude, codex: values.codex, gemini: values.gemini },
        });
      }}
      success={t("streamCheck.configSaved")}
      fields={[
        {
          key: "timeoutSeconds", id: "health-timeout-seconds",
          label: t(p + "timeout"), range: { min: 2, max: 60, unit: "seconds" },
        },
        {
          key: "maxRetries", id: "health-max-retries",
          label: t(p + "retries"), range: { min: 0, max: 5, unit: "retries" },
        },
        {
          key: "degradedThresholdSeconds", id: "health-degraded-threshold-seconds",
          label: t(p + "slow"), range: { min: 1, max: 30, unit: "seconds" },
        },
        { key: "claude", id: "health-claude-model", label: t("streamCheck.claudeModel") },
        { key: "codex", id: "health-codex-model", label: t("streamCheck.codexModel") },
        { key: "gemini", id: "health-gemini-model", label: t("streamCheck.geminiModel") },
      ]}
    />
  );
}
