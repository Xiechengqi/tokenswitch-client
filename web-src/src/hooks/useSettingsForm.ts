import { useCallback, useEffect, useRef, useState } from "react";

import i18n, { normalizeLanguage, type Language } from "@/i18n";
import { useSettingsQuery } from "@/lib/query";
import { SERVER_DEFAULT_SETTINGS } from "@/lib/serverDefaultSettings";
import { stableStringify } from "@/lib/stableStringify";
import type { Settings } from "@/types";

export type SettingsFormState = Omit<Settings, "language"> & {
  language: Language;
};

function normalizeSettings(
  data: Settings | null | undefined,
  language: Language,
): SettingsFormState {
  return {
    oauthQuotaRefreshIntervalMinutes:
      data?.oauthQuotaRefreshIntervalMinutes ??
      SERVER_DEFAULT_SETTINGS.oauthQuotaRefreshIntervalMinutes,
    oauthQuotaRefreshTimeoutSeconds:
      data?.oauthQuotaRefreshTimeoutSeconds ??
      SERVER_DEFAULT_SETTINGS.oauthQuotaRefreshTimeoutSeconds,
    language,
    backupIntervalHours:
      data?.backupIntervalHours ?? SERVER_DEFAULT_SETTINGS.backupIntervalHours,
    backupRetainCount:
      data?.backupRetainCount ?? SERVER_DEFAULT_SETTINGS.backupRetainCount,
    shareRouterDomain: data?.shareRouterDomain,
    upgradePolicy:
      data?.upgradePolicy ?? SERVER_DEFAULT_SETTINGS.upgradePolicy,
  };
}

export interface UseSettingsFormResult {
  settings: SettingsFormState | null;
  isLoading: boolean;
  initialLanguage: Language;
  conflict: boolean;
  isDirty: boolean;
  canSave: boolean;
  loadFailed: boolean;
  retryLoad: () => void;
  discardDraft: () => void;
  updateSettings: (updates: Partial<SettingsFormState>) => void;
  resetSettings: (serverData: Settings | null) => void;
  readPersistedLanguage: () => Language;
  syncLanguage: (lang: Language) => void;
}

export function useSettingsForm(): UseSettingsFormResult {
  const { data, isLoading, isPlaceholderData, isError, refetch } = useSettingsQuery();
  const baseline = useRef<string | null>(null);
  const [settingsState, setSettingsState] =
    useState<SettingsFormState | null>(null);
  const initialLanguageRef = useRef<Language>(normalizeLanguage(i18n.language));

  // i18n has already resolved the stored preference and the console context.
  const readPersistedLanguage = useCallback(() => normalizeLanguage(i18n.language), []);

  const syncLanguage = useCallback(
    (lang: Language) => {
      if (typeof window !== "undefined") {
        try {
          window.localStorage.setItem("language", lang);
        } catch (error) {
          console.warn("[i18n] Failed to persist language preference", error);
        }
      }
      if (normalizeLanguage(i18n.language) !== lang) {
        void i18n.changeLanguage(lang);
      }
    },
    [],
  );

  // Keep the last confirmed snapshot separate from the user's draft. An
  // identical refetch after a failure must not silently discard local edits.
  const trusted = !isError && !isPlaceholderData && data;
  const remote = trusted
    ? normalizeSettings(trusted, normalizeLanguage(trusted.language ?? initialLanguageRef.current))
    : null;
  const snapshot = remote && stableStringify(remote);
  const draft = settingsState && stableStringify(settingsState);
  const isDirty = draft !== baseline.current;
  const changed = snapshot !== baseline.current;
  const conflict = !!remote && isDirty && changed && draft !== snapshot;

  const updateSettings = useCallback(
    (updates: Partial<SettingsFormState>) => {
      if (!baseline.current) return;
      if (updates.language) syncLanguage(updates.language);
      setSettingsState((current) => current && { ...current, ...updates });
    },
    [syncLanguage],
  );

  const resetSettings = useCallback(
    (serverData: Settings | null) => {
      if (!serverData) return;
      const language = normalizeLanguage(
        serverData.language ?? initialLanguageRef.current,
      );
      const confirmed = normalizeSettings(serverData, language);
      baseline.current = stableStringify(confirmed);
      initialLanguageRef.current = language;
      setSettingsState(confirmed);
      syncLanguage(language);
    },
    [syncLanguage],
  );

  useEffect(() => {
    if (trusted && changed && !conflict) resetSettings(trusted);
  }, [trusted, changed, conflict, resetSettings]);

  return {
    settings: settingsState,
    isLoading: isLoading || isPlaceholderData || (!isError && !settingsState),
    isDirty,
    conflict,
    canSave: !!trusted && !changed && !!settingsState,
    loadFailed: !!isError,
    retryLoad: () => void refetch(),
    discardDraft: () => { if (trusted) resetSettings(trusted); },
    initialLanguage: initialLanguageRef.current,
    updateSettings,
    resetSettings,
    readPersistedLanguage,
    syncLanguage,
  };
}
