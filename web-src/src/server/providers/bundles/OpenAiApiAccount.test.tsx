import { webcrypto } from "node:crypto";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { invokeCommand } from "@/lib/runtime";
import { discoverBilling } from "@/lib/api/openaiAccount";
import type { ProviderResource } from "@/lib/api/providers";
import { OpenAiApiAccount, OpenAiApiSummary } from "./OpenAiApiAccount";

vi.mock("@/lib/runtime", () => ({ invokeCommand: vi.fn() }));
vi.mock("./ProviderAccountOpsCard", () => ({ ProviderAccountOpsCard: ({ children }: { children: React.ReactNode }) => <div>{children}</div> }));

const resource = {
  provider: { id: "test-provider" }, app: "codex", profileId: "codex.openai_api_key",
  revision: 4, runtime: { runtimeFingerprint: "test-scope" }, credentialConfigured: true,
} as ProviderResource;
const now = Date.now();
const local = { requests: 3, tokens: 33, estimatedUsd: 1.5, pricedRequests: 1, missingUsage: 1 };
const view = {
  enabled: false, official: null, local: { today: local, month: local },
  signals: {
    catalog: { status: "forbidden", at: now, count: null },
    billing: { status: "credit_balance_exhausted", at: now - 1 },
    inference: { status: "rate_limit_exceeded", at: now },
    models: [{ model: "sample", at: now, processingMs: 12, limits: [
      { kind: "requests", remaining: 2, limit: 47, resetAt: now - 1 },
      { kind: "tokens", remaining: 3, limit: 84, resetAt: now + 60000 },
    ] }],
  },
};
const command = vi.mocked(invokeCommand);
let container: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let client: QueryClient;
const render = async (changed = false) => {
  await act(async () => root.render(<QueryClientProvider client={client}>
    <OpenAiApiAccount resource={resource} changed={changed} />
  </QueryClientProvider>));
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 12)); });
};
const click = async (text: string) => {
  const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent === text);
  expect(button).toBeTruthy();
  await act(async () => button!.click());
};
beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("zh");
  container = document.createElement("div");
  root = createRoot(container);
  client = new QueryClient();
  command.mockReset().mockResolvedValue(view);
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  vi.unstubAllGlobals();
});

describe("OpenAI API account", () => {
  it("discards unsaved feature edits when switching users and submits only the selected scope", async () => {
    const allow = { audio: false, video: false, persistent: false, background: false };
    command.mockResolvedValue({ ...view, policy: { revision: "initial", rows: [
      { scope: "one", share: "Test", email: "one@example.com", allow },
      { scope: "two", share: "Test", email: "two@example.com", allow },
    ] } });
    await render();
    const controls = () => container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    expect(controls()).toHaveLength(4);
    await act(async () => controls()[0].click());
    const users = container.querySelector<HTMLSelectElement>('select[aria-label="Share 高级功能授权"]')!;
    await act(async () => {
      users.value = "1";
      users.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(controls()[0].checked).toBe(false);
    expect(command).toHaveBeenCalledTimes(1);
    await act(async () => controls()[3].click());
    await click("保存授权");
    expect(command.mock.calls.map(call => call[1]?.action)).toEqual(["status", "policy", "status"]);
    expect(command.mock.calls[1][1]?.policy).toEqual({
      revision: "initial", scope: "two", allow: { ...allow, background: true },
    });
  });
  it("requires two explicit clicks for a billable probe and never submits a prompt", async () => {
    const account = { ...view, capabilities: { model: "gpt-6.3-astra", permitted: true, fixed: false,
      efforts: ["low", "max"], features: { context: 1050000, output: 128000, structured: true } } };
    command.mockResolvedValue(account);
    await render();
    await click("运行测试");
    expect(command).toHaveBeenCalledTimes(1);
    command.mockResolvedValueOnce({ verified: true, httpStatus: 200, elapsedMs: 510, tokens: 42 });
    await click("确认并发起付费请求");
    expect(command.mock.calls[1][1]?.probe).toEqual({ kind: "text", model: "gpt-6.3-astra", confirmCharge: true });
    expect(container.textContent).toContain("验证通过");
    expect(container.textContent).toContain("42 Token");
  });
  it("only reads the saved credential and checks models on demand", async () => {
    await render(true);
    expect(command).not.toHaveBeenCalled();
    await render();
    expect(command.mock.calls[0][0]).toBe("openai_api_account");
    expect(command.mock.calls[0][1]).toEqual({ action: "status", providerId: "test-provider", providerRevision: 4, runtimeFingerprint: "test-scope" });
    expect(container.textContent).toContain("无权读取模型目录");
    expect(container.textContent).toContain("预付余额已耗尽");
    expect(container.textContent).toContain("请求或 Token 限流");
    expect(container.textContent).toContain("部分估算 $1.50");
    expect(container.textContent).not.toContain("2 / 47");
    expect(container.textContent).toContain("3 / 84");
    await click("验证模型目录");
    expect(command.mock.calls.map(call => call[1]?.action)).toEqual(["status", "catalog", "status"]);
    await click("连接官方账单");
    expect(container.querySelector('input[type="password"]')).toBeTruthy();
    expect(command).toHaveBeenCalledTimes(3);
  });
  it("labels same-scope estimates and drops outdated monthly budgets", async () => {
    const data = { asOf: Date.now(), key: { status: "active" }, costs: { key: { month: { usd: 7.5 }, remainingUsd: 12.5 } } };
    command.mockResolvedValue({ ...view, enabled: true, official: { data } });
    await act(async () => root.render(<QueryClientProvider client={client}><OpenAiApiSummary resource={resource} /></QueryClientProvider>));
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)); });
    expect(container.textContent).toContain("预计剩余月预算 $12.50");
    command.mockResolvedValue({ ...view, enabled: true, official: { data: { ...data, asOf: 1 } } });
    await act(async () => { await client.invalidateQueries(); await new Promise(resolve => setTimeout(resolve, 10)); });
    expect(container.textContent).not.toContain("$12.50");
    expect(container.textContent).toContain("本机本月");
  });
  it("requires explicit selections and sends no secret when connecting or clearing", async () => {
    const api = await import("@/lib/api/openaiAccount");
    const discovery = vi.spyOn(api, "discoverBilling").mockResolvedValue({
      challenge: "selection", organization: { id: "org" }, projects: [{ id: "project" }],
    });
    let enabled = false;
    command.mockImplementation(async (_, args) => {
      if (args?.action === "keys") return { keys: [{ id: "matching-key" }] };
      if (args?.action === "bind") enabled = true;
      if (args?.action === "disable") enabled = false;
      return { ...view, enabled };
    });
    try {
      await render();
      await click("连接官方账单");
      container.querySelector("input")!.value = "sk-admin-synthetic";
      await click("验证并读取项目");
      const [project, key] = Array.from(container.querySelectorAll("select"));
      expect(project.value).toBe("");
      expect(key.disabled).toBe(true);
      const select = async (field: HTMLSelectElement, value: string) => {
        field.value = value;
        await act(async () => { field.dispatchEvent(new Event("change", { bubbles: true })); });
      };
      await select(project, "project");
      expect(key.value).toBe("");
      await select(key, "matching-key");
      await click("确认绑定并同步");
      await render();
      expect(command.mock.calls.find(call => call[1]?.action === "bind")?.[1])
        .toMatchObject({ projectId: "project", keyId: "matching-key", challenge: "selection" });
      expect(JSON.stringify(command.mock.calls)).not.toContain("sk-admin-synthetic");
      await click("关闭并清除");
      expect(enabled).toBe(true);
      await click("关闭并清除");
      expect(enabled).toBe(false);
    } finally {
      discovery.mockRestore();
    }
  });
  it("encrypts Admin input before invoking the tunnel command", async () => {
    vi.stubGlobal("crypto", webcrypto);
    const pair = await webcrypto.subtle.generateKey({
      name: "RSA-OAEP", modulusLength: 2048, hash: "SHA-256", publicExponent: new Uint8Array([1, 0, 1]),
    }, true, ["encrypt", "decrypt"]);
    const publicKey = Buffer.from(await webcrypto.subtle.exportKey("spki", pair.publicKey)).toString("base64");
    command.mockResolvedValueOnce({ challenge: "once", publicKey }).mockResolvedValueOnce({ projects: [] });
    const secret = "synthetic-admin-value";
    await discoverBilling(resource, secret);
    expect(JSON.stringify(command.mock.calls)).not.toContain(secret);
    const payload = command.mock.calls[1][1];
    const decrypted = await webcrypto.subtle.decrypt(
      { name: "RSA-OAEP", label: new TextEncoder().encode("once") },
      pair.privateKey, Buffer.from(payload?.ciphertext as string, "base64"),
    );
    expect(new TextDecoder().decode(decrypted)).toBe(secret);
  });
});
