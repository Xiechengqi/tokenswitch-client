import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { useSaveSettingsMutation } from "@/lib/query";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { useSettingsForm, type SettingsFormState } from "./useSettingsForm";

interface SaveResult {
  requiresRestart: false;
}

export interface UseSettingsResult {
  settings: SettingsFormState | null;
  isLoading: boolean;
  isSaving: boolean;
  loadFailed: boolean;
  conflict: boolean;
  isDirty: boolean;
  retryLoad: () => void;
  configDir: string;
  updateSettings: (updates: Partial<SettingsFormState>) => void;
  saveSettings: (
    overrides?: Partial<SettingsFormState>,
    options?: { silent?: boolean },
  ) => Promise<SaveResult | null>;
  autoSaveSettings: (
    updates: Partial<SettingsFormState>,
  ) => Promise<SaveResult | null>;
  resetSettings: () => void;
}

export type { SettingsFormState };

function persistLanguage(language: SettingsFormState["language"]): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem("language", language);
  } catch (error) {
    console.warn("[settings] Failed to persist language preference", error);
  }
}

/**
 * Server-only settings state.
 *
 * The Server Web UI persists its JSON settings through /web-api and reads the
 * runtime config directory from /web-api/context. Desktop directory pickers,
 * auto-launch, tray refresh, plugin mutation, and application restart do not
 * belong in this product boundary.
 */
export function useSettings(): UseSettingsResult {
  const { t } = useTranslation();
  const saveMutation = useSaveSettingsMutation();
  const {
    settings,
    isLoading: isFormLoading,
    conflict,
    isDirty,
    canSave,
    loadFailed,
    retryLoad,
    updateSettings,
    discardDraft: resetSettings,
  } = useSettingsForm();
  const { configDir = "", role } = useWorkspaceScope();

  const persist = useCallback(
    async (
      nextSettings: SettingsFormState,
      options?: { silent?: boolean },
    ): Promise<SaveResult> => {
      // The tenant form only owns language. Quota preferences are saved
      // separately by AuthCenterPanel. Never send host defaults with either.
      const payload = role === "tenant" ? { language: nextSettings.language } : nextSettings;
      try {
        await saveMutation.mutateAsync(payload);
        persistLanguage(nextSettings.language);
        if (!options?.silent) {
          toast.success(
            t("notifications.settingsSaved", {
              defaultValue: "设置已保存",
            }),
            { closeButton: true },
          );
        }
        return { requiresRestart: false };
      } catch (error) {
        console.error("[settings] Failed to save Server settings", error);
        toast.error(
          t("notifications.settingsSaveFailed", {
            defaultValue: "保存设置失败: {{error}}",
            error: (error as Error)?.message ?? String(error),
          }),
        );
        throw error;
      }
    },
    [role, saveMutation, t],
  );

  const autoSaveSettings = useCallback(
    async (
      updates: Partial<SettingsFormState>,
    ): Promise<SaveResult | null> => {
      if (!settings || !canSave) return null;
      return persist({ ...settings, ...updates }, { silent: true });
    },
    [canSave, persist, settings],
  );

  const saveSettings = useCallback(
    async (
      overrides?: Partial<SettingsFormState>,
      options?: { silent?: boolean },
    ): Promise<SaveResult | null> => {
      if (!settings || !canSave) return null;
      return persist({ ...settings, ...overrides }, options);
    },
    [canSave, persist, settings],
  );

  return {
    settings,
    isLoading: isFormLoading,
    loadFailed,
    conflict,
    isDirty,
    retryLoad,
    isSaving: saveMutation.isPending,
    configDir,
    updateSettings,
    saveSettings,
    autoSaveSettings,
    resetSettings,
  };
}
