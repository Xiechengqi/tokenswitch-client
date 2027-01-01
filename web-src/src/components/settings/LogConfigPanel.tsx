import { extractErrorMessage } from "@/utils/errorUtils";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Switch } from "@/components/ui/switch";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { settingsApi, type LogConfig } from "@/lib/api/settings";

const LOG_LEVELS = ["error", "warn", "info", "debug", "trace"] as const;
function normalizeLogConfig(config: LogConfig): LogConfig {
  const enabled = config.enabled;
  const level = config.level;
  return {
    enabled,
    level,
    collectionEnabled:
      (config.collectionEnabled ?? true) && enabled && level === "info",
  };
}

export function LogConfigPanel() {
  const { t } = useTranslation();
  const [config, setConfig] = useState<LogConfig>({
    enabled: true,
    level: "info",
    collectionEnabled: true,
  });
  const [isLoading, setIsLoading] = useState(true);

  useEffect(() => {
    settingsApi
      .getLogConfig()
      .then((loaded) => setConfig(normalizeLogConfig(loaded)))
      .catch((e) => console.error("Failed to load log config:", e))
      .finally(() => setIsLoading(false));
  }, []);

  const handleChange = async (updates: Partial<LogConfig>) => {
    const previous = config;
    const newConfig = normalizeLogConfig({ ...config, ...updates });
    setConfig(newConfig);
    try {
      await settingsApi.setLogConfig(newConfig);
    } catch (e) {
      console.error("Failed to save log config:", e);
      toast.error(extractErrorMessage(e));
      setConfig(previous);
    }
  };

  if (isLoading) return null;

  return (
    <div className="space-y-6">
      <div className="flex items-center justify-between gap-4">
        <div className="space-y-0.5">
          <Label htmlFor="log-enabled">{t("settings.advanced.logConfig.enabled")}</Label>
          <p className="text-xs text-muted-foreground">
            {t("settings.advanced.logConfig.enabledDescription")}
          </p>
        </div>
        <Switch
          id="log-enabled"
          checked={config.enabled}
          onCheckedChange={(checked) => handleChange({ enabled: checked })}
        />
      </div>

      <div className="flex items-center justify-between gap-4">
        <div className="space-y-0.5">
          <Label htmlFor="log-level">{t("settings.advanced.logConfig.level")}</Label>
          <p className="text-xs text-muted-foreground">
            {t(`settings.advanced.logConfig.levelDesc.${config.level}`)}
          </p>
        </div>
        <Select
          value={config.level}
          disabled={!config.enabled}
          onValueChange={(value) =>
            handleChange({
              level: value as LogConfig["level"],
              ...(value === "info" ? {} : { collectionEnabled: false }),
            })
          }
        >
          <SelectTrigger id="log-level" className="w-[120px] shrink-0">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {LOG_LEVELS.map((level) => (
              <SelectItem key={level} value={level}>
                {t(`settings.advanced.logConfig.levels.${level}`)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      <div className="flex items-center justify-between gap-4">
        <div className="space-y-0.5">
          <Label htmlFor="log-collectionEnabled">{t("settings.advanced.logConfig.collectionEnabled")}</Label>
          <p className="text-xs text-muted-foreground">
            {t("settings.advanced.logConfig.collectionEnabledDescription")}
          </p>
          {(!config.enabled || config.level !== "info") && (
            <p className="text-xs text-amber-700 dark:text-amber-400">
              {t("settings.advanced.logConfig.collectionDisabled")}
            </p>
          )}
        </div>
        <Switch
          id="log-collectionEnabled"
          checked={config.collectionEnabled}
          disabled={!config.enabled || config.level !== "info"}
          onCheckedChange={(checked) =>
            handleChange({ collectionEnabled: checked })
          }
        />
      </div>
    </div>
  );
}
