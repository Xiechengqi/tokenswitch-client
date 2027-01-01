import { useTranslation } from "react-i18next";

import { changeLanguage, normalizeLanguage, type Language } from "@/i18n";

const AUTH_LANGUAGE_OPTIONS: Array<{ value: Language; label: string }> = [
  { value: "zh", label: "中文" },
  { value: "en", label: "EN" },
];

export function AuthLanguageSwitcher() {
  const { i18n, t } = useTranslation();
  const language = normalizeLanguage(i18n.resolvedLanguage ?? i18n.language);

  return (
    <div
      className="auth-language-switch"
      role="group"
      aria-label={t("settings.language")}
    >
      {AUTH_LANGUAGE_OPTIONS.map((option) => (
        <button
          key={option.value}
          type="button"
          className={language === option.value ? "active" : ""}
          aria-pressed={language === option.value}
          onClick={() => void changeLanguage(option.value, true)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
