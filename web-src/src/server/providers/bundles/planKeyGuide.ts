/**
 * Plan families only accept the key issued with that plan. `badKey` matches keys the
 * vendor documents as pay-as-you-go, `prefix` is what the plan key starts with.
 * Sources: docs/provider/api-key-coding-plans.md#套餐密钥指引.
 */
export interface PlanKeyGuide {
  id: string;
  url: string;
  prefix?: string;
  badKey?: RegExp;
}

const BAILIAN = { prefix: "sk-sp-", badKey: /^sk-(?!sp-)/ };
const MIMO = { prefix: "tp-", badKey: /^sk-/, url: "https://mimo.mi.com/platform/console/plan-manage" };
const MINIMAX = { prefix: "sk-cp-", badKey: /^sk-api-/ };

export const PLAN_KEY_GUIDES: Record<string, PlanKeyGuide> = {
  "family.ollama_cloud": { id: "ollama", url: "https://ollama.com/settings/keys" },
  "family.kimi_coding_api_key": { id: "kimi", url: "https://www.kimi.com/code/console" },
  "family.zhipu_glm_cn": { id: "zhipuCn", url: "https://bigmodel.cn/coding-plan/personal/overview" },
  "family.zhipu_glm_global": { id: "zhipuGlobal", url: "https://docs.z.ai/devpack/notice/api-key-management" },
  "family.bailian_coding_plan_cn": {
    id: "bailianCn", url: "https://bailian.console.aliyun.com/cn-beijing/subscription/coding-plan", ...BAILIAN,
  },
  "family.bailian_coding_plan_global": {
    id: "bailianGlobal", url: "https://www.alibabacloud.com/help/en/model-studio/coding-plan", ...BAILIAN,
  },
  "family.minimax_cn": { id: "minimaxCn", url: "https://platform.minimax.cn/console/plan", ...MINIMAX },
  "family.minimax_global": { id: "minimaxGlobal", url: "https://platform.minimax.io/console/plan", ...MINIMAX },
  "family.volcengine_coding_plan": {
    id: "volcengine", url: "https://console.volcengine.com/ark/region:ark+cn-beijing/apikey",
  },
  "family.xiaomi_mimo_token_plan": { id: "mimoCn", ...MIMO },
  "family.xiaomi_mimo_token_plan_sgp": { id: "mimoSgp", ...MIMO },
};

/** Volcengine's own advice against main-account keys. Only its usage API needs account keys. */
export const USAGE_KEY_SAFETY_URL = "https://www.volcengine.com/docs/6257/1400244";

export function wrongPlanKeyPrefix(guide: PlanKeyGuide | undefined, value: string): string | undefined {
  return guide?.badKey?.test(value.trim()) ? guide.prefix : undefined;
}
