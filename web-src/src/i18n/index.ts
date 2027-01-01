import i18n from "i18next";
import { initReactI18next } from "react-i18next";

import en from "./server-locales/en.json";
import { toast } from "sonner";

export type Language = "zh" | "zh-TW" | "en" | "ja";

const DEFAULT_LANGUAGE: Language = "en";

export function normalizeLanguage(value?: string): Language {
  const normalized = value?.trim().replace(/_/g, "-").toLowerCase();
  if (!normalized) return DEFAULT_LANGUAGE;
  if (normalized === "zh") return "zh";
  if (
    normalized === "zh-tw" ||
    normalized === "zh-hk" ||
    normalized === "zh-mo" ||
    normalized === "zh-hant" ||
    normalized.startsWith("zh-hant-")
  ) {
    return "zh-TW";
  }
  if (
    normalized === "zh-cn" ||
    normalized === "zh-sg" ||
    normalized === "zh-hans" ||
    normalized.startsWith("zh-hans-")
  ) {
    return "zh";
  }
  if (normalized === "ja" || normalized.startsWith("ja-")) return "ja";
  if (normalized === "en" || normalized.startsWith("en-")) return "en";
  return DEFAULT_LANGUAGE;
}

export const getInitialLanguage = (): Language => {
  if (typeof window !== "undefined") {
    try {
      const stored = window.localStorage.getItem("language");
      if (
        stored === "zh" ||
        stored === "zh-TW" ||
        stored === "en" ||
        stored === "ja"
      ) {
        return stored;
      }
    } catch (error) {
      console.warn("[i18n] Failed to read stored language preference", error);
    }
  }

  const navigatorLang =
    typeof navigator !== "undefined"
      ? (navigator.language?.toLowerCase() ??
        navigator.languages?.[0]?.toLowerCase())
      : undefined;

  return normalizeLanguage(navigatorLang);
};

const ACCOUNT_TRANSLATION_NAMESPACES = [
  "claudeOauth",
  "codexOauth",
  "copilot",
  "cursorOauth",
  "deepseekAccount",
  "geminiOauth",
  "grokOauth",
  "kiroOauth",
  "qoderOauth",
] as const;

function withSharedAccountTranslations<T extends Record<string, unknown>>(
  locale: T,
): T {
  const shared = locale.accountAuth;
  if (!shared || typeof shared !== "object" || Array.isArray(shared)) {
    return locale;
  }
  const translation: Record<string, unknown> = { ...locale };
  for (const namespace of ACCOUNT_TRANSLATION_NAMESPACES) {
    const existing = locale[namespace];
    translation[namespace] = {
      ...shared,
      ...(existing && typeof existing === "object" && !Array.isArray(existing)
        ? existing
        : {}),
    };
  }
  return translation as T;
}

const initialLanguage = getInitialLanguage();
const loaders = {
  ja: () => import("./server-locales/ja.json"),
  zh: () => import("./server-locales/zh.json"),
  "zh-TW": () => import("./server-locales/zh-TW.json"),
};

const resources: Record<string, { translation: Record<string, unknown> }> = {
  en: { translation: withSharedAccountTranslations(en) },
};

// Tests use synchronous t(..., { lng }) across all four dictionaries.
if (import.meta.env.MODE === "test") {
  await Promise.all(Object.entries(loaders).map(async ([language, load]) => {
    resources[language] = { translation: withSharedAccountTranslations((await load()).default) };
  }));
}

i18n.on("languageChanged", (language) => {
  if (typeof document !== "undefined") document.documentElement.lang = language;
});

// A prefetch can populate the resource store before context arrives.
const bootLanguage = resources[initialLanguage] ? initialLanguage : DEFAULT_LANGUAGE;

i18n.use(initReactI18next).init({
  resources,
  lng: bootLanguage,
  fallbackLng: "en",

  interpolation: {
    escapeValue: false, // React 已经默认转义
  },

  showSupportNotice: false,

  debug: false,
});

async function loadLanguage(language: Exclude<Language, "en">) {
  const locale = await loaders[language]();
  i18n.addResourceBundle(language, "translation", withSharedAccountTranslations(locale.default));
}

// Start alongside authentication, without changing the displayed language.
// A failed speculative read leaves the bundle missing so actual use retries it.
const prefetches = new Map<Language, Promise<void>>();
export function prefetchLanguage(language: Language) {
  if (language === "en" || i18n.hasResourceBundle(language, "translation") || prefetches.has(language)) return;
  const task = loadLanguage(language).catch(() => {}).finally(() => prefetches.delete(language));
  prefetches.set(language, task);
}

let selection = 0;

export async function changeLanguage(requested?: Language, persist = false): Promise<boolean> {
  const current = ++selection;
  // Without a workspace preference, keep a language already selected in
  // this window. Otherwise use the local preference even if it just loaded.
  const language = requested ?? (i18n.language === bootLanguage
    ? getInitialLanguage() : normalizeLanguage(i18n.language));
  const pending = prefetches.get(language);
  if (pending) await pending;
  if (current !== selection) return false;
  if (language !== "en" && !i18n.hasResourceBundle(language, "translation")) {
    try {
      await loadLanguage(language);
    } catch {
      if (current === selection) toast.error(i18n.t("settings.languageLoadFailed"));
      return false;
    }
  }
  if (current !== selection) return false;
  if (i18n.language !== language) await i18n.changeLanguage(language);
  if (current !== selection) return false;
  if (persist) {
    try {
      window.localStorage.setItem("language", language);
    } catch (error) {
      console.warn("[i18n] Failed to persist language preference", error);
    }
  }
  return true;
}

export default i18n;
