import { useCallback } from "react";

import { useSaveSettingsMutation } from "@/lib/query";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { useSettingsForm, type SettingsFormState } from "./useSettingsForm";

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
  autoSaveSettings: (updates: Partial<SettingsFormState>) => Promise<boolean>;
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

  const autoSaveSettings = useCallback(
    async (updates: Partial<SettingsFormState>) => {
      if (!settings || !canSave) return false;
      const nextSettings = { ...settings, ...updates };
      // The tenant form only owns language. Never send host defaults.
      const payload = role === "tenant" ? { language: nextSettings.language } : nextSettings;
      await saveMutation.mutateAsync(payload);
      persistLanguage(nextSettings.language);
      return true;
    },
    [canSave, role, saveMutation, settings],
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
    autoSaveSettings,
    resetSettings,
  };
}
