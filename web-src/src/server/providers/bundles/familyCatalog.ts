import { managedAuthProvidersMatch } from "@/lib/authBinding";
import {
  familyById,
  isArchivedFamily,
  profileById,
  providerRegistry,
  type CoreProviderApp,
  type ProviderFamilySpec,
} from "@/server/providerRegistry";
import { createDraftForProfile } from "@/server/providers/editor/providerDraft";
import { BUNDLE_TEST_APP_ORDER } from "./bundleDraft";
import { PLAN_KEY_GUIDES } from "./planKeyGuide";

export type FamilyCategoryId = "custom" | "subscription" | "plan_key" | "api_key";

// Keep the historical Group name as an alias so existing callers do not need
// to change just because the picker gained product-facing categories.
export type FamilyGroupId = FamilyCategoryId;

export type FamilyAuthKind = "oauth" | "api_key" | "aws" | "custom" | "public";

export const FAMILY_GROUP_ORDER: FamilyCategoryId[] = [
  "custom",
  "subscription",
  "plan_key",
  "api_key",
];

/**
 * Pinned above everything else and pre-selected. Bringing your own endpoint is
 * the one path that works no matter which vendor someone is on, so it is the
 * safest thing to land on; the subscription accounts sit right underneath and
 * cost one click for anyone who wanted those instead.
 */
export const CUSTOM_FAMILY_IDS = ["family.custom_http"] as const;

const CUSTOM_FAMILY_ID_SET = new Set<string>(CUSTOM_FAMILY_IDS);

/**
 * Product-facing order and membership, grouped by what the owner has to bring:
 * an account to sign in with, a key issued with a plan, or a platform key.
 * Anything not listed falls back to the API Key group.
 */
export const SUBSCRIPTION_FAMILY_IDS = [
  "family.claude_oauth",
  "family.openai_oauth",
  "family.google_oauth",
  "family.grok_oauth",
  "family.kimi_code",
  "family.ollama_device",
  "family.kiro_oauth",
  "family.amazon_q_oauth",
  "family.github_copilot",
  "family.muse_oauth",
  "family.muse_web",
  "family.qoder_cosy",
  "family.devin_oauth",
  "family.codebuddy_oauth",
  "family.workbuddy_oauth",
  "family.opencode_zen",
  "family.trae_solo",
  "family.trae_raw_chat",
  "family.trae_raw_chat_intl",
] as const;

export const PLAN_KEY_FAMILY_IDS = Object.keys(PLAN_KEY_GUIDES);

const API_KEY_FAMILY_IDS = [
  "family.anthropic_api_key",
  "family.openai_api_key",
  "family.gemini_api_key",
  "family.deepseek_api",
  "family.openrouter",
  "family.nvidia",
  "family.aws_bedrock_aksk",
  "family.aws_bedrock_api_key",
];

const SUBSCRIPTION_FAMILY_ID_SET = new Set<string>(SUBSCRIPTION_FAMILY_IDS);
const FAMILY_ORDER = new Map<string, number>(
  [...SUBSCRIPTION_FAMILY_IDS, ...PLAN_KEY_FAMILY_IDS, ...API_KEY_FAMILY_IDS].map((familyId, index) => [familyId, index]),
);

export function recommendedFamilyId(
  families: readonly ProviderFamilySpec[] = providerRegistry.families,
): string {
  const available = families.filter((family) => !isArchivedFamily(family.familyId));
  const exists = (familyId: string) =>
    available.some((family) => family.familyId === familyId);
  return (
    CUSTOM_FAMILY_IDS.find(exists) ??
    SUBSCRIPTION_FAMILY_IDS.find(exists) ??
    available[0]?.familyId ??
    "family.claude_oauth"
  );
}

export function recommendedFamily(
  families: readonly ProviderFamilySpec[] = providerRegistry.families,
): ProviderFamilySpec {
  return (
    familyById(recommendedFamilyId(families)) ??
    families[0] ??
    providerRegistry.families[0]!
  );
}

export function familyCategoryId(familyId: string): FamilyCategoryId {
  if (CUSTOM_FAMILY_ID_SET.has(familyId)) return "custom";
  if (SUBSCRIPTION_FAMILY_ID_SET.has(familyId)) return "subscription";
  return familyId in PLAN_KEY_GUIDES ? "plan_key" : "api_key";
}

export function familyGroupId(familyId: string): FamilyGroupId {
  return familyCategoryId(familyId);
}

/**
 * Registry labels are contract strings, so they stay English. "Custom" is the one
 * Family named after what it does rather than after a vendor, which makes it the
 * one label worth translating; everything else is a brand name and should not be.
 */
const FAMILY_LABEL_KEYS: Record<string, string> = {
  "family.custom_http": "providerBundle.familyCustom",
  "family.bailian_coding_plan_cn": "providerEdit.bailianCn",
  "family.bailian_coding_plan_global": "providerEdit.bailianGlobal",
};

export function familyLabel(
  family: ProviderFamilySpec,
  t: (key: string, options?: { defaultValue: string }) => string,
): string {
  const labelKey = FAMILY_LABEL_KEYS[family.familyId];
  return labelKey ? t(labelKey, { defaultValue: family.label }) : family.label;
}

/**
 * Search runs over the untranslated label, so the names people actually type for a
 * vendor, its plan or its models have to be listed here.
 */
const CATEGORY_SEARCH_ALIASES: Record<FamilyCategoryId, string> = {
  custom: "",
  subscription: "订阅 訂閱 subscription サブスクリプション 登录 登入 login ログイン 账号 帳號 account アカウント",
  plan_key: "套餐 方案 プラン coding plan token plan 订阅 訂閱 subscription サブスクリプション 密钥 金鑰 キー",
  api_key: "按量 随用随付 隨用隨付 従量 密钥 金鑰 キー",
};

const FAMILY_SEARCH_ALIASES: Record<string, string[]> = {
  "family.claude_oauth": ["claude official"],
  "family.custom_http": ["custom http", "自定义", "自訂", "カスタム"],
  "family.openai_oauth": ["chatgpt", "codex", "gpt"],
  "family.anthropic_api_key": ["claude"],
  "family.openai_api_key": ["chatgpt", "codex", "gpt"],
  "family.aws_bedrock_aksk": ["amazon", "亚马逊", "亞馬遜", "claude"],
  "family.aws_bedrock_api_key": ["amazon", "亚马逊", "亞馬遜", "claude"],
  "family.amazon_q_oauth": ["aws", "亚马逊", "亞馬遜"],
  "family.minimax_cn": ["海螺", "国内站", "國內站"],
  "family.minimax_global": ["海螺", "国际站", "國際站"],
  "family.zhipu_glm_cn": ["智谱", "智譜", "国内站", "國內站"],
  "family.zhipu_glm_global": ["智谱", "智譜", "z.ai", "zai", "国际站", "國際站"],
  "family.volcengine_coding_plan": ["火山引擎", "火山方舟", "ark", "豆包", "doubao"],
  "family.xiaomi_mimo_token_plan": ["小米", "国内站", "國內站"],
  "family.xiaomi_mimo_token_plan_sgp": ["小米", "新加坡"],
  "family.kimi_code": ["kimi code oauth", "kimi code", "moonshot", "月之暗面"],
  "family.kimi_coding_api_key": ["kimi code api key", "moonshot", "月之暗面"],
  "family.qoder_cosy": ["qoder cosy"],
  "family.devin_oauth": ["devin cli", "cognition"],
  "family.codebuddy_oauth": ["codebuddy"],
  "family.workbuddy_oauth": ["workbuddy", "办公"],
  "family.opencode_zen": ["opencode", "zen", "free"],
  "family.trae_solo": ["trae", "trae cn solo"],
  "family.trae_raw_chat": ["trae", "trae cn raw"],
  "family.trae_raw_chat_intl": ["trae", "trae intl raw"],
  "family.bailian_coding_plan_cn": ["alibaba", "alibaba china", "阿里云", "阿里雲", "百炼", "百煉", "中国站", "中國站", "国内站", "國內站", "通义", "通義", "千问", "千問", "qwen"],
  "family.bailian_coding_plan_global": [
    "alibaba",
    "alibaba global",
    "alibaba singapore", "阿里云", "阿里雲", "百炼", "百煉", "国际站", "國際站", "通义", "通義", "千问", "千問", "qwen",
  ],
};

export function familyAuthKind(family: ProviderFamilySpec): FamilyAuthKind {
  const profile = profileById(family.credentialProfileId);
  if (profile?.formComposition === "custom") return "custom";
  if (profile?.formComposition === "aws") return "aws";
  if (profile?.credentialPolicy.mode === "managed_account") return "oauth";
  // A static secret with no slots and auth scheme none has nothing to type.
  if (
    profile?.credentialPolicy.mode === "static_secret" &&
    profile.credentialPolicy.slots.length === 0 &&
    profile.credentialPolicy.authScheme === "none"
  ) {
    return "public";
  }
  return "api_key";
}

export function familyIsExperimental(family: ProviderFamilySpec): boolean {
  return family.surfaces.some((surface) => {
    const profile = profileById(surface.profileId);
    return profile?.maturity === "experimental";
  });
}

export function familySupportedApps(
  family: ProviderFamilySpec,
): CoreProviderApp[] {
  return BUNDLE_TEST_APP_ORDER.filter((app) =>
    family.surfaces.some((surface) => surface.app === app),
  );
}

const AUTH_KIND_SEARCH_ALIASES: Record<FamilyAuthKind, string> = {
  oauth: "oauth",
  api_key: "api key",
  aws: "aws aksk access key",
  custom: "",
  public: "no api key",
};

// Supported Apps stay out: nearly every type serves Claude and Codex, and the App
// buttons already filter by them, so matching them here would return everything.
export function familySearchText(family: ProviderFamilySpec): string {
  const profile = profileById(family.credentialProfileId);
  const preset = profile ? createDraftForProfile(profile) : undefined;
  return [
    family.familyId.replace("family.", "").split("_").join(" "),
    family.label,
    AUTH_KIND_SEARCH_ALIASES[familyAuthKind(family)],
    CATEGORY_SEARCH_ALIASES[familyCategoryId(family.familyId)],
    preset?.websiteUrl,
    ...(FAMILY_SEARCH_ALIASES[family.familyId] ?? []),
  ]
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
}

export function filterFamilies(
  families: readonly ProviderFamilySpec[],
  query: string,
  app?: CoreProviderApp | "all",
): ProviderFamilySpec[] {
  const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
  return families.filter((family) => {
    // Reader-only families still resolve existing bundles but cannot be picked.
    if (!family.surfaces.every((surface) => {
      const profile = profileById(surface.profileId);
      return profile?.visibility === "visible" && profile.creationPolicy === "create_allowed";
    })) return false;
    if (app && app !== "all" && !familySupportedApps(family).includes(app)) {
      return false;
    }
    if (!terms.length) return true;
    const text = familySearchText(family);
    return terms.every((term) => text.includes(term));
  });
}

export function groupFamilies(
  families: readonly ProviderFamilySpec[],
): Array<{ groupId: FamilyGroupId; families: ProviderFamilySpec[] }> {
  return FAMILY_GROUP_ORDER.flatMap((groupId) => {
    const grouped = families.filter(
      (family) => familyGroupId(family.familyId) === groupId,
    );
    grouped.sort(
      (left, right) =>
        (FAMILY_ORDER.get(left.familyId) ?? Number.MAX_SAFE_INTEGER) -
        (FAMILY_ORDER.get(right.familyId) ?? Number.MAX_SAFE_INTEGER),
    );
    return grouped.length ? [{ groupId, families: grouped }] : [];
  });
}

const managedFamilies = filterFamilies(providerRegistry.families, "").flatMap(family => {
  const profile = profileById(family.credentialProfileId);
  if (profile?.credentialPolicy.mode !== "managed_account" || profile.visibility !== "visible" ||
      profile.creationPolicy !== "create_allowed" || isArchivedFamily(family.familyId)) return [];
  return [{ family, provider: profile.credentialPolicy.accountProviderType }];
});

export function accountFamily(provider: string) {
  return managedFamilies.find(entry => managedAuthProvidersMatch(entry.provider, provider))?.family;
}

export function preferredManagedAccount<
  T extends { id: string; is_default: boolean; authIdentityGeneration: number; requiresReauthorization?: boolean },
>(accounts: readonly T[], inUse?: ReadonlyMap<string, unknown>, requestedId?: string): T | undefined {
  if (!inUse) return accounts.find(account => account.is_default) ?? accounts[0];
  const valid = accounts.filter(account => !account.requiresReauthorization);
  const candidates = valid.length ? valid : accounts;
  const idle = candidates.filter(account => !inUse.has(account.id));
  return candidates.find(account => account.id === requestedId)
    ?? idle.find(account => account.is_default) ?? idle[0]
    ?? candidates.find(account => account.is_default) ?? candidates[0];
}
