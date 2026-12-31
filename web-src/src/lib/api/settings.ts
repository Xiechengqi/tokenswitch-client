import { invokeCommand } from "@/lib/runtime";
import type { OtherInstallation } from "@/lib/backupFiles";
import type { BackupManifest, BackupRestoreResult } from "@/lib/server-legacy-api";
import type { Settings } from "@/types";

export const settingsApi = {
  async get(signal?: AbortSignal): Promise<Settings> {
    return await invokeCommand("get_settings", undefined, { signal });
  },

  async saveQuotaPreferences(settings: {oauthQuotaRefreshIntervalMinutes: number; oauthQuotaRefreshTimeoutSeconds: number}): Promise<boolean> {
    return invokeCommand("save_settings", { settings });
  },

  async save(settings: Settings): Promise<boolean> {
    return await invokeCommand("save_settings", { settings });
  },

  async openExternal(url: string): Promise<void> {
    let parsed: URL;
    try {
      parsed = new URL(url);
    } catch {
      throw new Error("Invalid URL");
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new Error("Unsupported URL scheme");
    }
    window.open(parsed.href, "_blank", "noopener,noreferrer");
  },

  async getLogConfig(): Promise<LogConfig> {
    return await invokeCommand("get_log_config");
  },

  async setLogConfig(config: LogConfig): Promise<boolean> {
    return await invokeCommand("set_log_config", { config });
  },

  async getApiManagement(): Promise<ApiManagementConfig> {
    return await invokeCommand("get_api_management");
  },

  async setApiManagement(
    config: ApiManagementConfig,
  ): Promise<ApiManagementConfig> {
    return await invokeCommand("set_api_management", { config });
  },

  async generateDebugToken(ttlHours: number): Promise<GeneratedDebugToken> {
    return await invokeCommand("generate_debug_token", { ttlHours });
  },

  async revokeDebugToken(): Promise<{ ok: boolean }> {
    return await invokeCommand("revoke_debug_token");
  },
};

export interface LogConfig {
  enabled: boolean;
  level: "error" | "warn" | "info" | "debug" | "trace";
  collectionEnabled: boolean;
}

export interface ApiManagementConfig {
  diagnosticsEnabled: boolean;
  logEnabled: boolean;
  restartEnabled: boolean;
  upgradeEnabled: boolean;
  logTailLines: number;
  tokenConfigured?: boolean;
  tokenExpiresAtMs?: number | null;
}

export interface GeneratedDebugToken {
  token: string;
  expiresAtMs: number;
  ttlHours: number;
}

export interface BackupEntry {
  filename: string;
  sizeBytes: number;
  createdAt: string;
  kind: "automatic" | "manual" | "preRestore" | "import" | "other";
  displayName?: string | null;
  /** Set when the backup was made by another installation. */
  otherInstallation?: OtherInstallation;
}

export interface BackupList {
  backups: BackupEntry[];
  status: {
    databaseIntegrityWarning?: string;
    lastAutomaticAtMs: number | null;
    automaticSpaceLimit?: number;
    nextAutomaticAtMs: number | null;
    lastFailure: { atMs: number; reason: string } | null;
    lastDownloadAtMs?: number | null;
    lastRestoreFailure?: { atMs: number; reason: string; code?: string } | null;
  };
}

export const backupsApi = {
  async createDbBackup(): Promise<BackupManifest> {
    return await invokeCommand("create_db_backup");
  },

  async listDbBackups(): Promise<BackupList> {
    return await invokeCommand("list_db_backups", { includeStatus: true });
  },

  async restoreDbBackup(filename: string, originalStopped = false): Promise<BackupRestoreResult> {
    return await invokeCommand("restore_db_backup", { filename, originalStopped });
  },

  async renameDbBackup(oldFilename: string, newName: string): Promise<string> {
    return await invokeCommand("rename_db_backup", { oldFilename, newName });
  },

  async deleteDbBackup(filename: string): Promise<void> {
    await invokeCommand("delete_db_backup", { filename });
  },
};
