import { createInstance } from "i18next";
import { expect, it } from "vitest";
import zh from "@/i18n/server-locales/zh.json";
import tw from "@/i18n/server-locales/zh-TW.json";
import en from "@/i18n/server-locales/en.json";
import ja from "@/i18n/server-locales/ja.json";
import { SERVICE_FAILURE_REASONS, BLOCK_REASONS, type UsageMetrics, type UsageRequest } from "@/types/usage";
import { blockedModels, outcomeLabelKey, requestDurationMs, successRate, usageModel, usageService } from "./format";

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

it("excludes stops and rejections and shows a dash for a zero denominator", () => {
  const metrics = { successCount: 0, serviceFailureCount: 0, unknownFailureCount: 0, stoppedCount: 3, rejectedCount: 8 } as UsageMetrics;
  expect(successRate(metrics)).toBe("-");
  expect(successRate({ ...metrics, successCount: 1 })).toBe("100.0%");
  expect(successRate({ ...metrics, serviceFailureCount: 1 })).toBe("0.0%");
  expect(successRate({ ...metrics, successCount: 2, unknownFailureCount: 1, serviceFailureCount: 1 })).toBe("50.0%");
});

it("uses the classified result even for 502 and falls back safely on old rows", () => {
  const row = { outcome: "upstream_error", statusCode: 502 } as UsageRequest;
  expect(outcomeLabelKey(row)).toBe("usage.failureClass.unknown");
  expect(outcomeLabelKey({ ...row, serviceFailureReason: "network" })).toBe("usage.serviceFailure.network");
  for (const failureClass of ["stopped", "rejected", "unknown"] as const) {
    expect(outcomeLabelKey({ ...row, failureClass })).toBe(`usage.failureClass.${failureClass}`);
  }
});

it("shows a duration only when one was measured, with or without an end time", () => {
  const row = { outcome: "success", endToEndDurationMs: 1200 } as const;
  expect(requestDurationMs(row)).toBe(1200);
  expect(requestDurationMs({ ...row, completedAtMs: 5 })).toBe(1200);
  expect(requestDurationMs({ ...row, completedAtMs: 0 })).toBe(0);
  expect(requestDurationMs({ ...row, outcome: "pending" })).toBe(0);
  expect(requestDurationMs({ ...row, endToEndDurationMs: 0 })).toBe(0);
});

it("provides failure diagnostics and usage record labels in all four languages", () => {
  for (const { usage } of [zh, tw, en, ja]) {
    for (const key of ["failureReasons", "failureTimes", "viewRecords", "openService", "moreReasons", "collapseReasons",
      "omittedFailures", "complete", "successOnly", "missingUsage", "rawOutcome", "usageCoverage", "queryFailed"] as const) expect(usage[key]).toBeTruthy();
    for (const key of ["service", "stopped", "rejected", "unknown"] as const) expect(usage.failureClass[key]).toBeTruthy();
    expect(usage.usageState.missing_on_success).toBeTruthy();
    expect(usage.usageState.not_applicable).toBeTruthy();
  }
});

it("keeps share block keys aligned and uses plain wording in all four languages", () => {
  for (const { usage } of [zh, tw, en, ja]) {
    for (const section of [usage.blockReason, usage.blockAction, usage.blockAlert]) {
      expect(Object.keys(section)).toEqual(Object.keys(section === usage.blockReason ? zh.usage.blockReason :
        section === usage.blockAction ? zh.usage.blockAction : zh.usage.blockAlert));
    }
    expect(Object.keys(usage.blockReason)).toEqual([...BLOCK_REASONS]);
    expect(Object.keys(usage.blockAction)).toEqual([...BLOCK_REASONS]);
    const labels = [usage.blockReason, usage.blockAction, usage.blockAlert, usage.failureClass.blocked,
      usage.blockAdvice, usage.blockResolved, usage.blockTimes, usage.blockTimes_one, usage.omittedBlocks, usage.omittedBlocks_one];
    expect(labels.every(Boolean)).toBe(true);
    expect(JSON.stringify(labels)).not.toMatch(/provider|反代/i);
  }
});

it("recognizes model and incomplete failures without overriding success or a caller stop", () => {
  const row = { outcome: "upstream_error", failureKind: "empty_incomplete_response", serviceFailureReason: "upstream" } as UsageRequest;
  expect(outcomeLabelKey(row)).toBe("usage.serviceFailure.incomplete");
  expect(outcomeLabelKey({ ...row, outcome: "success" })).toBe("usage.outcomeValue.success");
  expect(outcomeLabelKey({ ...row, serviceFailureReason: null, failureClass: "stopped" })).toBe("usage.failureClass.stopped");
  expect(outcomeLabelKey({ ...row, serviceFailureReason: null, failureClass: "rejected", failureKind: "model_not_found" })).toBe("usage.modelUnavailable");
});

it("localizes request actions and accessible row names in every language", () => {
  for (const { usage, health, share } of [zh, tw, en, ja]) {
    expect(usage.viewRequest).toContain("{{time}}");
    expect(usage.modelUnavailable).toBeTruthy();
    expect(share.latestFailure).toContain("{{reason}}");
    for (const key of ["stopped", "rejected", "unknown", "blocked"] as const) expect(usage.requestAdvice[key]).toBeTruthy();
    for (const key of ["account", "key", "network", "address", "quota", "rate_limit", "timeout", "upstream", "model", "incomplete"] as const) {
      expect(health.advice[key]).toBeTruthy();
    }
  }
});

it.each([
  [{ failureKind: "upstream_model_rejected", failureClass: "rejected" }, "usage.modelUnavailable"],
  [{ streamStatus: "missing_terminal", failureClass: "unknown" }, "usage.serviceFailure.incomplete"],
  [{ streamStatus: "incomplete", serviceFailureReason: "upstream" }, "usage.serviceFailure.incomplete"],
] as const)("uses explicit request evidence for %o", (evidence, key) => {
  const row = { outcome: "upstream_error", ...evidence } as UsageRequest;
  expect(outcomeLabelKey(row)).toBe(key);
  expect(outcomeLabelKey({ ...row, outcome: "pending" })).toBe("usage.outcomeValue.pending");
  expect(outcomeLabelKey({ ...row, serviceFailureReason: "timeout", failureClass: "service" })).toBe("usage.serviceFailure.timeout");
});

it.each([
  [zh, "诊断", "客服", "模型", "：", "。"],
  [tw, "診斷", "客服", "模型", "：", "。"],
  [en, "Diagnostics", "support", "model", ": ", "."],
  [ja, "診断", "サポート", "モデル", "：", "。"],
] as const)("localizes request-specific guidance and punctuation #%#", ({ usage, health, share }, diagnosis, support, model, colon, period) => {
  expect.soft(usage.requestAdvice.unknown.indexOf(diagnosis)).toBeGreaterThanOrEqual(0);
  expect.soft(usage.requestAdvice.unknown.indexOf(support)).toBeGreaterThan(usage.requestAdvice.unknown.indexOf(diagnosis));
  expect.soft(usage.requestAdvice.timeout).toContain(model);
  expect.soft(usage.requestAdvice.timeout).not.toBe(health.advice.timeout);
  expect.soft(usage.serverRestarted).toContain("Client");
  expect.soft(usage.requestAdvice.serverRestarted).toBeTruthy();
  expect.soft(usage.resultWithLimit).toBe("{{reason}}" + colon + "{{limit}}");
  expect.soft(usage.requestAdvice.blockAction).toBe("{{action}}" + period);
  expect.soft(share.latestFailure).toContain("{{time}}");
});

it("shows the same response failure even on a 404 or an incomplete stream", () => {
  expect(SERVICE_FAILURE_REASONS).toContain("response");
  for (const locale of [zh, tw, en, ja]) {
    expect(locale.usage.serviceFailure.response).toBeTruthy();
    expect(locale.health.advice.responseAddress).toBeTruthy();
    expect(locale.health.advice.response).toBeTruthy();
  }
  expect(outcomeLabelKey({ outcome: "client_error", statusCode: 404, failureClass: "service",
    serviceFailureReason: "response", streamStatus: "incomplete" } as UsageRequest)).toBe("usage.serviceFailure.response");
});

it.each([
  ["zh", zh, "另外 2 个模型"],
  ["zh-TW", tw, "另外 2 個模型"],
  ["en", en, "2 more models"],
  ["ja", ja, "ほか 2 モデル"],
] as const)("shows named models before unrecorded requests without repeating the total in %s", async (lng, translation, more) => {
  const i18n = createInstance();
  await i18n.init({ lng, resources: { [lng]: { translation } }, fallbackLng: false });
  const t = i18n.getFixedT(lng);
  const caller = { shareId: "team", userEmail: "a@b.c", lastAtMs: 0, active: true, reason: "model_not_allowed" as const,
    count: 2, models: [{ model: "gpt-5.4", count: 2 }] };
  const missing = { model: null, count: 5 };
  expect.soft(blockedModels(t, caller)).toBe("gpt-5.4");
  expect.soft(blockedModels(t, { ...caller, count: 5, models: [missing] })).toBe(translation.usage.modelUnrecorded);
  expect.soft(blockedModels(t, { ...caller, count: 11, omittedModelCount: 2,
    models: [...caller.models, { model: "b", count: 1 }, { model: "c", count: 1 }, missing] }))
    .toBe(`gpt-5.4 × 2 · b × 1 · c × 1 · ${more} · ${translation.usage.modelUnrecorded} × 5`);
});

it("explains input overflow in each locale without relabeling old rejections", () => {
  const row = { outcome: "client_error", failureClass: "rejected", statusCode: 400 } as UsageRequest;
  expect(outcomeLabelKey(row)).toBe("usage.failureClass.rejected");
  const overflow = { ...row, failureKind: "context_length_exceeded" };
  expect(outcomeLabelKey(overflow)).toBe("usage.contextLengthExceeded");
  expect(outcomeLabelKey({ ...overflow, failureClass: "stopped" })).toBe("usage.failureClass.stopped");
  for (const { usage } of [zh, tw, en, ja]) {
    expect(usage.contextLengthExceeded).toBeTruthy();
    for (const term of ["Codex", "Claude Code", "/compact"]) {
      expect(usage.requestAdvice.contextLengthExceeded).toContain(term);
    }
  }
  expect(zh.usage.contextLengthExceeded).toBe("对话太长，超过了这个模型能接收的长度");
  expect(zh.usage.requestAdvice.contextLengthExceeded).toBe("在 Codex 或 Claude Code 里输入 /compact 压缩对话，或换一个能接收更长内容的模型");
});

it("names the tool a service lacks in each locale", () => {
  const row = { outcome: "client_error", failureClass: "rejected", statusCode: 400 } as UsageRequest;
  const kinds = ["web_fetch_unsupported", "code_execution_unsupported", "server_tool_unsupported"] as const;
  expect(outcomeLabelKey({ ...row, failureKind: "web_search_unsupported" })).toBe("share.people.noSearch");
  expect(outcomeLabelKey({ ...row, failureKind: "web_search_unsupported", failureClass: "stopped" })).toBe("usage.failureClass.stopped");
  for (const failureKind of kinds) {
    expect(outcomeLabelKey({ ...row, failureKind })).toBe(`usage.serverToolUnsupported.${failureKind}`);
  }
  for (const { usage } of [zh, tw, en, ja]) {
    expect(new Set(kinds.map(kind => usage.serverToolUnsupported[kind])).size).toBe(3);
    expect(usage.requestAdvice.serverToolUnsupported).toBeTruthy();
  }
  expect([zh, tw, en, ja].map(({ share }) => share.people.noSearch)).toEqual([
    "不支持网页搜索", "不支援網頁搜尋", "Web search isn’t supported", "ウェブ検索には対応していません",
  ]);
});
