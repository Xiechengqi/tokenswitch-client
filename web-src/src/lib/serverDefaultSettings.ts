import type { Settings } from "@/types";
import { DEFAULT_UPGRADE_POLICY } from "@/lib/upgradePolicyDefaults";

/** Mirrors default_ui_settings() in src/domain/settings/ui_settings.rs. */
export const SERVER_DEFAULT_LANGUAGE = "zh";
export const SERVER_DEFAULT_SETTINGS: Settings = {
  oauthQuotaRefreshIntervalMinutes: 30,
  oauthQuotaRefreshTimeoutSeconds: 10,
  language: SERVER_DEFAULT_LANGUAGE,
  backupIntervalHours: 12,
  backupRetainCount: 3,
  upgradePolicy: DEFAULT_UPGRADE_POLICY,
};
