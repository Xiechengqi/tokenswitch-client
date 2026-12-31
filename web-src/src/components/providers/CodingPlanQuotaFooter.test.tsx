import { act } from "react";
import type { TFunction } from "i18next";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";

import i18n from "@/i18n";
import type { CodingPlanQuotaReason, CodingPlanQuotaSnapshot, ProviderResource } from "@/lib/api/providers";
import { invokeCommand } from "@/lib/runtime";
import {
  CodingPlanQuotaFooter,
  formatCodingPlanQuotaSummary,
  formatCodingPlanQuotaWindow,
} from "./CodingPlanQuotaFooter";

vi.mock("@/lib/runtime", () => ({ invokeCommand: vi.fn() }));

const translations: Record<string, string> = {
  "provider.codingPlanQuota.fiveHour": "5h",
  "provider.codingPlanQuota.weekly": "Weekly",
  "provider.codingPlanQuota.monthly": "Monthly",
  "provider.codingPlanQuota.resetsIn": "resets in {{time}}",
  "provider.codingPlanQuota.unknown": "Unknown",
  "provider.codingPlanQuota.unavailable": "Unavailable",
  "provider.codingPlanQuota.quotaAvailable": "Quota available",
};

const t = ((key: string, options?: Record<string, unknown>) => {
  const template = translations[key] ?? key;
  return template.replace("{{time}}", String(options?.time ?? ""));
}) as TFunction;

function snapshot(
  state: CodingPlanQuotaSnapshot["quota"]["state"],
): CodingPlanQuotaSnapshot {
  return {
    providerKey: { app: "claude", providerId: "coding-plan" },
    providerRevision: 2,
    credentialGeneration: 3,
    runtimeFingerprint: "runtime-2",
    profileId: "claude.kimi_coding_api_key",
    source: state === "stale" ? "stale_cache" : "live",
    quota: { state, windows: [] },
  };
}

describe("CodingPlanQuotaFooter formatting", () => {
  it("omits reset plan amounts independently for each window", () => {
    const plan = snapshot("stale");
    plan.quota.observedAtMs = 1;
    plan.quota.windows = [
      { kind: "five_hour", utilization: 100, used: 9, limit: 9 },
      { kind: "weekly", utilization: 12 },
    ];
    const text = formatCodingPlanQuotaSummary(plan, i18n.getFixedT("zh"), 86_400_000);
    expect(text).toContain("已重置，等待更新");
    expect(text).not.toMatch(/100%|9\/9/);
    expect(text).toContain("12%");
  });

  it("formats amount, utilization, and reset without dropping zero usage", () => {
    expect(
      formatCodingPlanQuotaWindow(
        {
          kind: "five_hour",
          utilization: 25,
          used: 0,
          limit: 100,
          unit: "requests",
          resetsAtMs: Date.UTC(2026, 7, 14, 15, 30),
        },
        t,
        Date.UTC(2026, 7, 14, 13, 0),
      ),
    ).toBe("5h 0/100 requests 25% resets in 2h30m");
  });

  it("keeps stale quota windows visible and surfaces unavailable reasons", () => {
    const stale = snapshot("stale");
    stale.quota.plan = "Coding Pro";
    stale.quota.windows = [{ kind: "weekly", utilization: 68 }];
    expect(formatCodingPlanQuotaSummary(stale, t, 0)).toBe(
      "Coding Pro · Weekly 68%",
    );

    const unavailable = snapshot("unavailable");
    unavailable.quota.reason = "Quota endpoint is not published";
    expect(formatCodingPlanQuotaSummary(unavailable, t, 0)).toBe(
      "Unavailable",
    );
  });

  it("labels a model-scoped quota window without hiding its base window kind", () => {
    expect(
      formatCodingPlanQuotaWindow(
        { kind: "weekly", scope: "kimi_k3", utilization: 65 },
        t,
        0,
      ),
    ).toBe("Weekly (kimi k3) 65%");
  });
});

describe("CodingPlanQuotaFooter reasons", () => {
  const codes: CodingPlanQuotaReason[] = [
    "no_quota_api", "usage_key_missing", "plan_key_missing", "key_rejected",
    "permission_denied", "service_busy", "model_balances_only", "unreadable",
  ];
  afterEach(() => vi.unstubAllGlobals());

  async function show(reasonCode: CodingPlanQuotaReason | undefined, separateKey: boolean, onEdit?: () => void) {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    const container = document.createElement("div");
    const root = createRoot(container);
    const value = snapshot(reasonCode === "no_quota_api" ? "unavailable" : "unknown");
    value.quota = { ...value.quota, reason: "internal english detail", reasonCode };
    vi.mocked(invokeCommand).mockResolvedValue(value);
    const resource = {
      app: "claude", provider: { id: "coding-plan" }, revision: 2,
      runtime: {
        runtimeFingerprint: "runtime-2",
        codingPlan: { quota: { cacheTtlMs: 60_000, credentialSlots: [
          { role: separateKey ? "access_key_id" : "inference_credential", slot: "x" },
        ] } },
      },
    } as unknown as ProviderResource;
    await act(async () => root.render(
      <QueryClientProvider client={new QueryClient()}>
        <CodingPlanQuotaFooter resource={resource} inline onEditUsageKey={onEdit} />
      </QueryClientProvider>,
    ));
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 10)); });
    return { container, close: () => act(async () => root.unmount()) };
  }

  it("has its own words for every reason in every language", () => {
    for (const language of ["zh", "zh-TW", "en", "ja"]) {
      const text = i18n.getFixedT(language);
      const words = codes.map((reasonCode) => {
        const value = snapshot("unknown");
        value.quota.reason = "internal english detail";
        value.quota.reasonCode = reasonCode;
        return formatCodingPlanQuotaSummary(value, text, 0);
      });
      expect(new Set(words).size).toBe(codes.length);
      for (const word of words) expect(word).not.toMatch(/internal|codingPlanQuota/);
    }
  });

  it("states an optional gap quietly and links to the fields only where they exist", async () => {
    await i18n.changeLanguage("zh");
    const onEdit = vi.fn();
    const missing = await show("usage_key_missing", true, onEdit);
    expect(missing.container.textContent).toBe("没填用量查询密钥，这里不显示用量，不影响使用 · 去填写");
    await act(async () => missing.container.querySelector("button")!.click());
    expect(onEdit).toHaveBeenCalledOnce();
    await missing.close();

    const readOnly = await show("usage_key_missing", true);
    expect(readOnly.container.querySelector("button")).toBeNull();
    await readOnly.close();

    const none = await show("no_quota_api", false, onEdit);
    expect(none.container.textContent).toBe("这个套餐不支持查询用量");
    await none.close();

    const denied = await show("permission_denied", true, onEdit);
    expect(denied.container.textContent).toContain("密钥没有查询用量的权限 · 去修改");
    expect(denied.container.innerHTML).not.toContain("internal english detail");
    await denied.close();

    const failed = await show("unreadable", false);
    expect(failed.container.textContent).toContain("还没查到额度 · 返回的内容看不懂");
    expect(failed.container.innerHTML).not.toContain("internal english detail");
    await failed.close();

    const planKey = await show("key_rejected", false, onEdit);
    expect(planKey.container.textContent).toContain("密钥被拒绝，读不到用量");
    expect(planKey.container.textContent).not.toContain("去修改");
    await planKey.close();
  });
});
