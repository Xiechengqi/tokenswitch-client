import { useTranslation } from "react-i18next";
import { CopyButton } from "./TechnicalInfo";

export function ServerConfigDirSettings({ configDir }: { configDir: string }) {
  const { t } = useTranslation();
  return (
    <div className="space-y-2">
      <p className="text-xs text-muted-foreground">{t("settings.serverConfigDir.description")}</p>
      <div className="flex flex-wrap items-center gap-2">
        <code className="min-w-0 break-all">{configDir || "—"}</code>
        {configDir && <CopyButton text={configDir} />}
      </div>
    </div>
  );
}
