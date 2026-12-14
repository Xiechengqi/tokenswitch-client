import { useCallback, useEffect, useRef, useState } from "react";

import i18n, { normalizeLanguage, type Language } from "@/i18n";
import { useSettingsQuery } from "@/lib/query";
import { SERVER_DEFAULT_SETTINGS } from "@/lib/serverDefaultSettings";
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
  updateSettings: (updates: Partial<SettingsFormState>) => void;
  resetSettings: (serverData: Settings | null) => void;
  readPersistedLanguage: () => Language;
  syncLanguage: (lang: Language) => void;
}

export function useSettingsForm(): UseSettingsFormResult {
  const { data, isLoading, isPlaceholderData } = useSettingsQuery();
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

  useEffect(() => {
    // The query's temporary defaults are not the user's saved preference.
    if (isPlaceholderData || (!data && isLoading)) return;
    const language = normalizeLanguage(
      data?.language ?? readPersistedLanguage(),
    );
    setSettingsState(normalizeSettings(data, language));
    initialLanguageRef.current = language;
    syncLanguage(language);
  }, [data, isLoading, isPlaceholderData, readPersistedLanguage, syncLanguage]);

  const updateSettings = useCallback(
    (updates: Partial<SettingsFormState>) => {
      if (updates.language) syncLanguage(updates.language);
      setSettingsState((current) => {
        const next = {
          ...(current ??
            normalizeSettings(undefined, readPersistedLanguage())),
          ...updates,
        };
        return next;
      });
    },
    [readPersistedLanguage, syncLanguage],
  );

  const resetSettings = useCallback(
    (serverData: Settings | null) => {
      if (!serverData) return;
      const language = normalizeLanguage(
        serverData.language ?? readPersistedLanguage(),
      );
      setSettingsState(normalizeSettings(serverData, language));
      syncLanguage(initialLanguageRef.current);
    },
    [readPersistedLanguage, syncLanguage],
  );

  return {
    settings: settingsState,
    isLoading: isLoading || isPlaceholderData,
    initialLanguage: initialLanguageRef.current,
    updateSettings,
    resetSettings,
    readPersistedLanguage,
    syncLanguage,
  };
}
