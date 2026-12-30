import { describe, expect, it } from "vitest";

import { familyById, profileById, providerRegistry } from "@/server/providerRegistry";
import {
  CUSTOM_FAMILY_IDS,
  FAMILY_GROUP_ORDER,
  PLAN_KEY_FAMILY_IDS,
  SUBSCRIPTION_FAMILY_IDS,
  familyAuthKind,
  familyCategoryId,
  familyGroupId,
  familyIsExperimental,
  familyLabel,
  familySearchText,
  familySupportedApps,
  filterFamilies,
  groupFamilies,
  preferredManagedAccount,
  recommendedFamily,
  recommendedFamilyId,
} from "./familyCatalog";

describe("familyCatalog", () => {
  it("recommends Custom as the default Family", () => {
    expect(recommendedFamilyId()).toBe("family.custom_http");
    expect(recommendedFamily().familyId).toBe("family.custom_http");
  });

  it("falls back to the subscription order when Custom is filtered out", () => {
    const withoutCustom = providerRegistry.families.filter(
      (family) => family.familyId !== "family.custom_http",
    );
    expect(recommendedFamilyId(withoutCustom)).toBe("family.claude_oauth");
  });

  it("translates the Custom label and finds it by its translated name", () => {
    const custom = familyById("family.custom_http")!;
    expect(custom.label).toBe("Custom");
    expect(familyLabel(custom, () => "自定义")).toBe("自定义");
    expect(familyLabel(familyById("family.openrouter")!, () => "自定义")).toBe(
      familyById("family.openrouter")!.label,
    );
    expect(
      filterFamilies(providerRegistry.families, "自定义").map(
        (family) => family.familyId,
      ),
    ).toEqual(["family.custom_http"]);
  });

  it("places every visible Family into exactly one category", () => {
    const visible = filterFamilies(providerRegistry.families, "");
    const groups = groupFamilies(visible);
    const groupedIds = groups.flatMap((group) =>
      group.families.map((family) => family.familyId),
    );
    expect(FAMILY_GROUP_ORDER).toEqual(["custom", "subscription", "plan_key", "api_key"]);
    expect(groups[0]?.groupId).toBe("custom");
    expect(groups[0]?.families.map((family) => family.familyId)).toEqual([
      ...CUSTOM_FAMILY_IDS,
    ]);
    expect(new Set(groupedIds).size).toBe(groupedIds.length);
    expect([...groupedIds].sort()).toEqual(
      visible.map((family) => family.familyId).sort(),
    );
    expect(
      groups
        .find((group) => group.groupId === "subscription")
        ?.families.map((family) => family.familyId),
    ).toEqual(SUBSCRIPTION_FAMILY_IDS.filter((id) => visible.some((family) => family.familyId === id)));
    expect(
      groups
        .find((group) => group.groupId === "api_key")
        ?.families.map((family) => family.familyId),
    ).toEqual([
      "family.anthropic_api_key",
      "family.openai_api_key",
      "family.gemini_api_key",
      "family.deepseek_api",
      "family.openrouter",
      "family.nvidia",
      "family.aws_bedrock_aksk",
      "family.aws_bedrock_api_key",
    ]);
    expect(groups.find((group) => group.groupId === "plan_key")?.families.map((family) => family.familyId))
      .toEqual(PLAN_KEY_FAMILY_IDS);
    // Every typed coding plan needs key guidance, and verified types come first in each group.
    for (const family of visible) {
      if (profileById(family.credentialProfileId)?.codingPlan) expect(familyCategoryId(family.familyId)).toBe("plan_key");
    }
    for (const group of groups) {
      const flags = group.families.map(familyIsExperimental);
      expect(flags).toEqual([...flags].sort((a, b) => Number(a) - Number(b)));
    }
    expect(familyCategoryId("family.custom_http")).toBe("custom");
    expect(familyGroupId("family.custom_http")).toBe("custom");
    expect(familyCategoryId("family.future_provider")).toBe("api_key");
    const futureFamily = {
      ...providerRegistry.families[0]!,
      familyId: "family.future_provider",
    };
    expect(
      groupFamilies([...providerRegistry.families, futureFamily])
        .find((group) => group.groupId === "api_key")
        ?.families.some(
          (family) => family.familyId === "family.future_provider",
        ),
    ).toBe(true);
  });

  it("classifies auth, experimental maturity, and supported Apps", () => {
    expect(familyAuthKind(familyById("family.claude_oauth")!)).toBe("oauth");
    expect(familyAuthKind(familyById("family.openrouter")!)).toBe("api_key");
    expect(familyAuthKind(familyById("family.aws_bedrock_aksk")!)).toBe("aws");
    expect(familyAuthKind(familyById("family.custom_http")!)).toBe("custom");
    expect(familyAuthKind(familyById("family.opencode_zen")!)).toBe("public");
    expect(familyCategoryId("family.opencode_zen")).toBe("subscription");
    expect(familyCategoryId("family.grok_oauth")).toBe("subscription");
    expect(familyCategoryId("family.ollama_device")).toBe("subscription");
    expect(familyCategoryId("family.ollama_cloud")).toBe("plan_key");
    expect(familyCategoryId("family.kimi_coding_api_key")).toBe("plan_key");
    expect(familyCategoryId("family.bailian_coding_plan_cn")).toBe("plan_key");
    expect(familyIsExperimental(familyById("family.kiro_oauth")!)).toBe(true);
    for (const query of ["cursor", "antigravity", "agy"]) {
      expect(filterFamilies(providerRegistry.families, query)).toEqual([]);
    }
    expect(familySupportedApps(familyById("family.openai_oauth")!)).toEqual([
      "codex",
      "claude",
    ]);
  });

  it("keeps DeepSeek API available and never offers archived Web accounts", () => {
    const archived = familyById("family.deepseek_account")!;
    const api = familyById("family.deepseek_api")!;
    expect(recommendedFamilyId([archived, api])).toBe(api.familyId);
    for (const app of ["all", "claude", "codex"] as const) {
      expect(filterFamilies(providerRegistry.families, "deepseek", app)).toEqual([api]);
      expect(filterFamilies(providerRegistry.families, "", app)).not.toContain(archived);
    }
  });

  it("finds types by the words owners use and leaves App support to the App filter", () => {
    const find = (query: string) => groupFamilies(filterFamilies(providerRegistry.families, query))
      .flatMap((group) => group.families.map((family) => family.familyId.replace("family.", "")));
    const bailian = ["bailian_coding_plan_cn", "bailian_coding_plan_global"];
    for (const query of ["通义", "千问", "qwen", "阿里云"]) expect(find(query)).toEqual(bailian);
    for (const query of ["豆包", "方舟", "doubao", "火山"]) expect(find(query)).toEqual(["volcengine_coding_plan"]);
    for (const query of ["moonshot", "月之暗面", "Kimi"]) expect(find(query)).toEqual(["kimi_code", "kimi_coding_api_key"]);
    expect(find("claude")).toEqual(["claude_oauth", "anthropic_api_key", "aws_bedrock_aksk", "aws_bedrock_api_key"]);
    expect(find("codex")).toEqual(["openai_oauth", "openai_api_key"]);
    expect(find("gemini")).toEqual(["gemini_api_key"]);
    expect(find("亚马逊")).toContain("aws_bedrock_api_key");
    expect(find("智谱 国内站")).toEqual(["zhipu_glm_cn"]);
    expect(find("套餐")).toEqual(find("coding plan"));
    expect(find("套餐")).toHaveLength(PLAN_KEY_FAMILY_IDS.length);
    expect(find("订阅")).toEqual(expect.arrayContaining(["claude_oauth", "zhipu_glm_cn"]));
    expect(find("硅基流动")).toEqual([]);
  });

  it("filters Families by search text and App", () => {
    const grok = filterFamilies(providerRegistry.families, "grok");
    expect(grok.map((family) => family.familyId)).toEqual([
      "family.grok_oauth",
    ]);
    const codexOnly = filterFamilies(providerRegistry.families, "", "codex");
    expect(
      codexOnly.every((family) =>
        family.surfaces.some((surface) => surface.app === "codex"),
      ),
    ).toBe(true);
    expect(familySearchText(familyById("family.openrouter")!)).toContain(
      "openrouter",
    );
  });

  it("prefers the default managed account", () => {
    expect(
      preferredManagedAccount([
        { id: "second", is_default: false, authIdentityGeneration: 1 },
        { id: "first", is_default: true, authIdentityGeneration: 2 },
      ])?.id,
    ).toBe("first");
    expect(
      preferredManagedAccount([
        { id: "only", is_default: false, authIdentityGeneration: 1 },
      ])?.id,
    ).toBe("only");
  });
});
