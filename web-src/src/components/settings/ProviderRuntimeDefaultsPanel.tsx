import { useTranslation } from "react-i18next";
import { providersApi } from "@/lib/api/providers";
import { AdvancedSettingsForm } from "./AdvancedSettingsForm";

async function loadDefaults() {
  const defaults = await providersApi.getRequestDefaults();
  return {
    requestTimeoutSeconds: String(defaults.requestTimeoutSeconds),
    streamFirstByteTimeoutSeconds: String(defaults.streamFirstByteTimeoutSeconds),
    streamIdleTimeoutSeconds: String(defaults.streamIdleTimeoutSeconds),
  };
}

export function ProviderRuntimeDefaultsPanel({ onDirtyChange }: { onDirtyChange: (dirty: boolean) => void }) {
  const { t } = useTranslation();
  const p = "settings.advanced.providerDefaults.";
  return (
    <div className="space-y-4">
      <p className="text-xs text-muted-foreground">{t(p + "priority")}</p>
      <AdvancedSettingsForm
        onDirtyChange={onDirtyChange}
        load={loadDefaults}
        save={async values => {
          await providersApi.saveRequestDefaults({
            requestTimeoutSeconds: Number(values.requestTimeoutSeconds),
            streamFirstByteTimeoutSeconds: Number(values.streamFirstByteTimeoutSeconds),
            streamIdleTimeoutSeconds: Number(values.streamIdleTimeoutSeconds),
          });
        }}
        success={t("notifications.settingsSaved")}
        fields={[
          {
            key: "requestTimeoutSeconds", id: "server-default-requestTimeoutSeconds",
            label: t(p + "request"), range: { min: 1, max: 3600, unit: "seconds" },
          },
          {
            key: "streamFirstByteTimeoutSeconds", id: "server-default-streamFirstByteTimeoutSeconds",
            label: t(p + "first"), range: { min: 1, max: 600, unit: "seconds" }, note: t(p + "firstNote"),
          },
          {
            key: "streamIdleTimeoutSeconds", id: "server-default-streamIdleTimeoutSeconds",
            label: t(p + "idle"), range: { min: 1, max: 3600, unit: "seconds" },
          },
        ]}
      />
    </div>
  );
}
