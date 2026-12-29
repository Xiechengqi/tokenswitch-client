import { createInstance } from "i18next";
import { expect, it } from "vitest";
import zh from "@/i18n/server-locales/zh.json";
import tw from "@/i18n/server-locales/zh-TW.json";
import en from "@/i18n/server-locales/en.json";
import ja from "@/i18n/server-locales/ja.json";
import { usageModel, usageService } from "./format";

it.each([
  ["zh", zh, "未选定服务", "未知"],
  ["zh-TW", tw, "未選定服務", "未知"],
  ["en", en, "No service selected", "Unknown"],
  ["ja", ja, "サービス未選択", "不明"],
] as const)("localizes missing service and model in %s", async (lng, translation, name, unknown) => {
  const i18n = createInstance();
  await i18n.init({ lng, resources: { [lng]: { translation } }, fallbackLng: false });
  const t = i18n.getFixedT(lng);
  for (const bundleId of ["unresolved-route", "pending-route"]) {
    expect(usageService(t, { bundleId, providerName: "Unresolved route" })).toEqual({ name, id: undefined });
  }
  for (const model of ["unknown", "", null, undefined]) expect(usageModel(t, model)).toBe(unknown);
  expect(usageService(t, { bundleId: "abc", providerName: "G" })).toEqual({ name: "G", id: "abc" });
  expect(usageModel(t, "model-x")).toBe("model-x");
});
