import { describe, expect, it } from "vitest";
import en from "@/i18n/server-locales/en.json";
import ja from "@/i18n/server-locales/ja.json";
import tw from "@/i18n/server-locales/zh-TW.json";
import zh from "@/i18n/server-locales/zh.json";
import { familyById } from "@/server/providerRegistry";
import { PLAN_KEY_GUIDES, wrongPlanKeyPrefix } from "./planKeyGuide";

describe("plan key guide", () => {
  it("covers each plan in four languages with a plain description and an https link", () => {
    const ids = Object.values(PLAN_KEY_GUIDES).map((guide) => guide.id).sort();
    for (const [familyId, guide] of Object.entries(PLAN_KEY_GUIDES)) {
      expect(familyById(familyId)).toBeTruthy();
      expect(guide.url).toMatch(/^https:\/\//);
      expect(Boolean(guide.badKey)).toBe(Boolean(guide.prefix));
    }
    for (const { providerGuide, providerBundle } of [zh, tw, en, ja]) {
      expect(Object.keys(providerGuide.plan).sort()).toEqual(ids);
      expect(Object.keys(providerGuide.key).sort()).toEqual(ids);
      expect(Object.keys(providerGuide)).toEqual(Object.keys(zh.providerGuide));
      expect(JSON.stringify(providerGuide) + JSON.stringify(providerBundle.categoryPlanKey)).not.toMatch(/OAuth|provider\b|反代/i);
    }
  });

  it("flags only keys the vendor documents as pay-as-you-go", () => {
    const check = (familyId: string, value: string) => wrongPlanKeyPrefix(PLAN_KEY_GUIDES["family." + familyId], value);
    for (const id of ["bailian_coding_plan_cn", "bailian_coding_plan_global"]) {
      expect(check(id, " sk-abc")).toBe("sk-sp-");
      expect(check(id, "sk-sp-abc")).toBeUndefined();
    }
    for (const id of ["xiaomi_mimo_token_plan", "xiaomi_mimo_token_plan_sgp"]) {
      expect(check(id, "sk-abc")).toBe("tp-");
      for (const key of ["tp-abc", "ttp-abc"]) expect(check(id, key)).toBeUndefined();
    }
    expect(check("minimax_cn", "sk-api-abc")).toBe("sk-cp-");
    for (const key of ["sk-cp-abc", "eyJ.old", ""]) expect(check("minimax_cn", key)).toBeUndefined();
    for (const id of ["zhipu_glm_cn", "kimi_coding_api_key", "volcengine_coding_plan", "openrouter"])
      expect(check(id, "sk-abc")).toBeUndefined();
  });
});
