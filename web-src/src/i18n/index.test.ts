import { afterEach, describe, expect, it, vi } from "vitest";

import i18n, { getInitialLanguage, normalizeLanguage } from "./index";
import serverEn from "./server-locales/en.json";
import serverJa from "./server-locales/ja.json";
import serverZh from "./server-locales/zh.json";
import serverZhTW from "./server-locales/zh-TW.json";

const serverLocales = {
  en: serverEn,
  ja: serverJa,
  zh: serverZh,
  "zh-TW": serverZhTW,
} as const;

const languages = ["en", "ja", "zh", "zh-TW"] as const;

const criticalKeys = [
  "confirm.deleteProvider",
  "confirm.deleteProviderMessage",
  "provider.unsavedChanges.title",
  "provider.unsavedChanges.editMessage",
  "provider.unsavedChanges.discard",
  "provider.unsavedChanges.keepEditing",
  "provider.share.enable",
  "provider.share.sharing",
  "provider.share.stop",
  "provider.share.resume",
  "provider.share.resumeShort",
  "provider.share.delete",
  "provider.share.deleteConfirmTitle",
  "provider.share.deleteConfirmMessage",
  "provider.share.deleteRemember",
  "settings.serverVersion.rollback",
  "settings.serverVersion.rollbackConfirmTitle",
  "settings.serverVersion.rollbackConfirmMessage",
  "share.confirmDeleteTitle",
  "share.confirmDeleteMessage",
  "share.freeAccess.title",
] as const;

const codexFeatureKeys = [
  "fastMode",
  "fastModeDescription",
  "imageGeneration",
  "imageGenerationDescription",
  "websocket",
  "websocketDescription",
] as const;

const providerBundleKeys = [
  "cardConnection",
  "categoryApiKey",
  "categoryCustom",
  "categorySubscription",
  "categoryPlanKey",
  "familySearchPlaceholder",
  "stepNavigation",
  "stepFamily",
  "stepShare",
  "shareAddressBuyers",
  "shareAddressChange",
  "shareAddressRented",
  "shareAddressUnavailable",
  "gapCredential",
  "validation.accountRequired",
] as const;

describe("initial Client language", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    localStorage.clear();
    history.replaceState(null, "", "/");
  });

  it("uses the browser preference when the Router did not supply a language", () => {
    vi.stubGlobal("navigator", { language: "en-US" });
    history.replaceState(null, "", "/?embed=1&view=providers");
    expect(getInitialLanguage()).toBe("en");
    expect(localStorage.getItem("language")).toBeNull();
  });

  it("uses the browser preference while exchanging a standalone Router login ticket", () => {
    vi.stubGlobal("navigator", { language: "en-US" });
    history.replaceState(null, "", "/web-api/auth/router-launch");
    expect(getInitialLanguage()).toBe("en");
    expect(localStorage.getItem("language")).toBeNull();
    localStorage.setItem("language", "ja");
    expect(getInitialLanguage()).toBe("ja");
  });

  it.each(languages)("keeps the cached %s preference while opening the frame", (language) => {
    history.replaceState(null, "", "/?embed=1");
    localStorage.setItem("language", language);
    expect(getInitialLanguage()).toBe(language);
  });

  it("retains browser language detection for standalone sign-in", () => {
    vi.stubGlobal("navigator", { language: "ja-JP" });
    expect(getInitialLanguage()).toBe("ja");
  });
});

it.each(languages)("has a startup error and no technical loading label in %s", language => {
  expect(serverLocales[language].server.common).not.toHaveProperty("runtime");
  expect(i18n.getResource(language, "translation", "server.common.loadFailed")).toBeTruthy();
});

describe("language normalization", () => {
  it.each([
    ["zh", "zh"],
    ["zh-CN", "zh"],
    ["zh_Hans_CN", "zh"],
    ["zh-TW", "zh-TW"],
    ["zh-Hant-HK", "zh-TW"],
    ["ja-JP", "ja"],
    ["en-US", "en"],
    ["zh-XX", "en"],
    ["fr-FR", "en"],
    [undefined, "en"],
  ] as const)("maps %s to %s", (input, expected) => {
    expect(normalizeLanguage(input)).toBe(expected);
  });
});

describe("i18n resources", () => {
  it.each(languages)("spells out Usage ranges and refresh intervals in %s", lng => {
    const { usage, common } = serverLocales[lng];
    expect([usage.preset1d, usage.preset7d, usage.preset14d, usage.preset30d]).not.toContainEqual(expect.stringMatching(/^\d+d$/));
    expect(common.navigation).toBeTruthy();
    expect(usage.refreshSeconds).toContain("{{seconds}}");
    for (const seconds of [10, 30, 60]) {
      const label = i18n.t("usage.refreshSeconds", { lng, seconds });
      expect(label).toContain(String(seconds));
      expect(label).toMatch(/秒|seconds/);
    }
  });

  it("keeps every nested USD quota message complete without locale fallback", () => {
    const leaves=(value:unknown,prefix=""):string[] => value && typeof value==="object"
      ? Object.entries(value).flatMap(([key,child])=>leaves(child,prefix ? `${prefix}.${key}`:key)) : [prefix];
    const keys=leaves(serverEn.share.userLimit.valueQuota).sort();
    for(const language of languages) {
      expect(leaves(serverLocales[language].share.userLimit.valueQuota).sort()).toEqual(keys);
      for(const key of keys) {
        const path=`share.userLimit.valueQuota.${key}`;
        const text=i18n.getResource(language,"translation",path);
        expect(typeof text).toBe("string");expect(text.trim()).not.toBe("");
        expect(i18n.t(path,{lng:language,fallbackLng:false})).toBe(text);
      }
    }
  });
  it("keeps the Server storage settings copy complete in every language", () => {
    const leaves=(value:unknown,prefix=""):string[] => value && typeof value==="object"
      ? Object.entries(value).flatMap(([key,child])=>leaves(child,prefix ? `${prefix}.${key}`:key)) : [prefix];
    const keys=leaves(serverEn.settings.serverStorage).sort();
    expect(keys.length).toBeGreaterThan(0);
    for(const language of languages) {
      expect(leaves(serverLocales[language].settings.serverStorage).sort(),language).toEqual(keys);
      for(const key of keys) {
        const text=i18n.getResource(language,"translation",`settings.serverStorage.${key}`);
        expect(typeof text).toBe("string");expect(text.trim()).not.toBe("");
      }
    }
  });
  it("uses service creation wording", () => {
    expect(serverZh.providerBundle.stepFamily).toBe("选择供应商");
    expect(serverZh.providerBundle.stepShare).toBe("接入与授权");
    expect(serverZh.providerBundle.categorySubscription).toBe("登录账号");
    expect(serverZh.providerBundle.categoryPlanKey).toBe("套餐密钥");
    expect(serverZh.providerBundle.categoryApiKey).toBe("按量付费密钥");
    expect(serverZh.providerBundle.categoryCustom).toBe("自定义");
  });

  it.each(languages)("uses full impact and unsaved messages in %s", (language) => {
    const { providerEdit, providerBundle } = serverLocales[language];
    expect(providerBundle).not.toHaveProperty("stepSupply");
    expect(providerEdit.impact.trim()).not.toBe("");
    expect(providerEdit.unsavedBoth.trim()).not.toBe("");
  });

  it("provides every critical dialog string in all supported languages", () => {
    for (const language of languages) {
      for (const key of criticalKeys) {
        expect(i18n.exists(key, { lng: language }), `${language}:${key}`).toBe(
          true,
        );
        expect(i18n.t(key, { lng: language }), `${language}:${key}`).not.toBe(
          key,
        );
      }
    }
  });

  it("loads the standalone Server locale resources", () => {
    for (const language of languages) {
      expect(i18n.t("provider.share.sectionTitle", { lng: language })).toBe(
        serverLocales[language].provider.share.sectionTitle,
      );
    }
  });

  it("provides Server Provider Bundle editor copy in every supported language", () => {
    for (const language of languages) {
      for (const key of providerBundleKeys) {
        const path = key.split(".");
        const expected = path.reduce<unknown>(
          (value, segment) =>
            value && typeof value === "object"
              ? (value as Record<string, unknown>)[segment]
              : undefined,
          serverLocales[language].providerBundle,
        );
        expect(i18n.t(`providerBundle.${key}`, { lng: language })).toBe(
          expected,
        );
      }
    }
  });

  it.each(["userLimit"])(
    "provides Server Share %s copy in every supported language",
    (block) => {
      const keys = Object.keys(
        serverEn.share[block as keyof typeof serverEn.share] as Record<
          string,
          string
        >,
      );
      expect(keys.length).toBeGreaterThan(0);
      for (const language of languages) {
        const bundle = serverLocales[language].share[block] as Record<
          string,
          string
        >;
        expect(Object.keys(bundle).sort(), `${language}:key-set`).toEqual(
          [...keys].sort(),
        );
        for (const key of keys) {
          const verifyLeaves = (value: unknown, path: string) => {
            if (value && typeof value === "object") {
              for (const [child, leaf] of Object.entries(value)) verifyLeaves(leaf, `${path}.${child}`);
            } else {
              expect(typeof value, `${language}:${path} must be a string`).toBe("string");
              expect(i18n.t(path, { lng: language }), `${language}:${path}`).toBe(value);
            }
          };
          verifyLeaves(bundle[key], `share.${block}.${key}`);
        }
      }
    },
  );

  it("provides Server Codex feature copy in every supported language", () => {
    for (const language of languages) {
      for (const key of codexFeatureKeys) {
        expect(i18n.t(`codexOauth.${key}`, { lng: language })).toBe(
          serverLocales[language].codexOauth[key],
        );
      }
    }
  });

  it.each(languages)(
    "provides Share editing actions in %s without translation fallback",
    (language) => {
      for (const key of [
        "common.apply",
        "share.ownerOnly.title",
        "share.ownerOnly.hint",
        "share.ownerOnly.restore",
        "share.ownerOnly.market",
        "share.ownerOnly.summary",
        "share.ownerOnly.current",
        "share.ownerOnly.users",
        "share.ownerOnly.public",
        "usage.blockReason.owner_only",
        "usage.blockAction.owner_only",
        "usage.blockAlert.owner_only",
        "usage.blockAlert.owner_only_one",
        "share.userLimit.reloadShare",
        "share.userLimit.remoteChanged",
      ]) {
        const value = i18n.getResource(language, "translation", key);
        expect(typeof value, `${language}:${key}`).toBe("string");
        expect(value.trim().length, `${language}:${key}`).toBeGreaterThan(0);
        expect(i18n.t(key, { lng: language, fallbackLng: false })).toBe(value);
      }
    },
  );

  it("shares account copy while retaining provider-specific overrides", () => {
    for (const language of languages) {
      expect(i18n.t("claudeOauth.retry", { lng: language })).toBe(
        serverLocales[language].accountAuth.retry,
      );
      expect(
        i18n.t("codexOauth.selectAccountPlaceholder", { lng: language }),
      ).toBe(serverLocales[language].codexOauth.selectAccountPlaceholder);
    }
  });
});

it("keeps health explanations and service failure keys aligned in all four languages", () => {
  for (const locale of Object.values(serverLocales)) {
    for (const [actual, expected] of [
      [locale.health, serverEn.health],
      [locale.health.advice, serverEn.health.advice],
      [locale.usage.serviceFailure, serverEn.usage.serviceFailure],
    ]) {
      expect(Object.keys(actual).sort()).toEqual(Object.keys(expected).sort());
      for (const text of Object.values(actual)) if (typeof text === "string") expect(text.trim()).not.toBe("");
    }
  }
});

describe("on-demand language switches", () => {
  afterEach(() => {
    vi.doUnmock("./server-locales/ja.json");
    i18n.addResourceBundle("ja", "translation", serverJa);
  });

  it("keeps the previous translations until the requested bundle arrives", async () => {
    const { changeLanguage } = await import("./index");
    await i18n.changeLanguage("en");
    i18n.removeResourceBundle("ja", "translation");
    let finish!: () => void;
    const ready = new Promise<void>(resolve => { finish = resolve; });
    vi.doMock("./server-locales/ja.json", async () => {
      await ready;
      return { default: serverJa };
    });
    const loading = changeLanguage("ja");
    expect(i18n.t("share.title")).toBe(serverEn.share.title);
    finish();
    expect(await loading).toBe(true);
    expect(i18n.t("share.title")).toBe(serverJa.share.title);
  });

  it("leaves a usable language and the saved preference unchanged on a missing chunk", async () => {
    const { changeLanguage } = await import("./index");
    await i18n.changeLanguage("zh");
    i18n.removeResourceBundle("ja", "translation");
    vi.doMock("./server-locales/ja.json", () => { throw new Error("offline"); });
    localStorage.setItem("language", "zh");
    expect(await changeLanguage("ja", true)).toBe(false);
    expect(i18n.t("share.title")).toBe(serverZh.share.title);
    expect(localStorage.getItem("language")).toBe("zh");
    localStorage.clear();
  });
});
