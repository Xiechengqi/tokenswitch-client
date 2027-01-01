import { readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import { expect, it } from "vitest";
import { PROVIDER_REFRESH_TITLE_KEY } from "@/utils/providerQuotaUi";
import zh from "./server-locales/zh.json";
import tw from "./server-locales/zh-TW.json";
import en from "./server-locales/en.json";
import ja from "./server-locales/ja.json";

// Zen wording is maintained separately.
const excluded = /^(zenModels\.|streamCheck\.zen|connection\.zen)/;
const exceptions: Record<string, RegExp> = {
  "copilot.deploymentEnterprise": /GitHub Enterprise Server/g, // Official deployment name.
  "codexOauth.shareCost": /Share → (图片|圖片|Images)/g, // Router download path.
  "share.userLimit.readOnly": /Share (市场|市場|Market)/g, // Router market name.
  "share.userLimit.valueQuota.readiness.resource_unpriced": /Share (市场|市場|Market)/g, // Router market seats.
};

function strings(tree: object, prefix = ""): [string, string][] {
  return Object.entries(tree).flatMap(([key, value]): [string, string][] =>
    typeof value === "string" ? [[prefix + key, value]] : strings(value, prefix + key + "."));
}

it.each(Object.entries({ zh, "zh-TW": tw, en, ja }))("uses consistent UI terms in %s", (lang, locale) => {
  const violations = strings(locale).filter(([key, value]) => {
    if (excluded.test(key)) return false;
    const text = exceptions[key] ? value.replace(exceptions[key], "") : value;
    if (lang === "en") {
      return /\bserver\b/i.test(text) || text.split(/[.!?]\s+/).some(sentence =>
        /\b(Providers?|Shares?)\b/.test(sentence.replace(/^(Providers?|Shares?)\b/, "")));
    }
    if (lang === "ja") return /\b(Share|Server|Provider)\b|所有者|共有(?:settings|Tunnel)/.test(text);
    return /\b(Share|Server|Owner|Provider|App|Surface|Driver|Profile)\b|反代|主人/.test(text);
  });
  expect(violations.map(([key]) => key)).toEqual([]);
});

it.each([
  [zh, "添加服务", "选择供应商", "服务"],
  [tw, "新增服務", "選擇供應商", "服務"],
  [en, "Add service", "Choose provider", "Services"],
  [ja, "サービスを追加", "プロバイダーを選択", "サービス"],
] as const)("distinguishes services from providers #%#", (locale, add, choose, services) => {
  expect(locale.providers.addProvider).toBe(add);
  expect(locale.providerBundle.stepFamily).toBe(choose);
  expect(locale.usage.providerStats).toBe(services);
  for (const feature of ["grokImageGenerationEnabled", "grokImageEditEnabled", "grokVideoGenerationEnabled"] as const) {
    expect(locale.grokOauth[feature]).toBeTruthy();
    expect(locale.grokOauth[`${feature}Description`]).toBeTruthy();
  }
});

it("capitalizes standalone English client labels", () => {
  expect(en.usage.clientStats).toBe("Clients");
  expect(en.usage.client).toBe("Client");
});

it.each([zh, tw, en, ja])("does not attribute generic errors to the Client #%#", ({ operationError }) => {
  expect([operationError.detail, operationError.server, operationError.hidden].join(" ")).not.toContain("Client");
});

it.each([zh, tw])("names the Router destination for image tests #%#", ({ codexOauth }) => {
  for (const key of ["openShare", "goShare", "chatTestNote", "sharePending", "autoPending"] as const) {
    expect(codexOauth[key]).toContain("Router");
  }
});

it("keeps literal translation defaults for UI terms in sync", () => {
  const root = resolve(import.meta.dirname, "..");
  const labels = new Map(strings(zh));
  const mismatch: string[] = [];
  const calls = /\bt\(\s*["']([\w.-]+)["']\s*,\s*(?:\{[^{}]*?\bdefaultValue:\s*)?("(?:(?:\\.)|[^"\\])*"|'[^']*')/g;
  const terms = /供应商|反代|主人|站长|服务器|服务端|\b(Providers?|Shares?|Server|Owner|Apps?|Surface|Driver|Profile)\b/;
  for (const file of readdirSync(root, { recursive: true })) {
    if (!/\.tsx?$/.test(file) || /zen|\.test\./i.test(file)) continue;
    const source = readFileSync(resolve(root, file), "utf8")
      .replace(/\bPROVIDER_REFRESH_TITLE_KEY\b/g, JSON.stringify(PROVIDER_REFRESH_TITLE_KEY));
    for (const [, key, literal] of source.matchAll(calls)) {
      const label = labels.get(key);
      if (excluded.test(key) || !label) continue;
      const fallback = literal.startsWith('"') ? JSON.parse(literal) : literal.slice(1, -1);
      if (terms.test(fallback) || /服务|分享|Client|接口|归属邮箱|所有者|供应商|只给自己用|Router 站长|上游撤销/.test(label)) {
        if (label !== fallback) mismatch.push(file + " " + key);
      }
    }
  }
  expect(mismatch).toEqual([]);
});
