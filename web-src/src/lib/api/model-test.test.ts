import { beforeEach, expect, it, vi } from "vitest";
import { modelTestAllProviders, modelTestProvider } from "./model-test";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@/lib/runtime", () => ({ invokeCommand: invoke }));

beforeEach(() => { invoke.mockReset(); });

it("keeps manual and batch model tests free of optional Zen diagnostics", async () => {
  await modelTestProvider("codex", "zen");
  await modelTestAllProviders("claude");
  expect(invoke.mock.calls).toEqual([
    ["model_test_provider", { appType: "codex", providerId: "zen" }],
    ["model_test_all_providers", { appType: "claude", proxyTargetsOnly: false }],
  ]);
});

it("sends exactly one requested Zen diagnostic through the existing invoke", async () => {
  await modelTestProvider("claude", "zen", "images");
  await modelTestProvider("codex", "zen", "tools");
  expect(invoke.mock.calls).toEqual([
    ["model_test_provider", { appType: "claude", providerId: "zen", zenImageProbe: true }],
    ["model_test_provider", { appType: "codex", providerId: "zen", zenToolProbe: true }],
  ]);
});
