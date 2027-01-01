import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ProviderBundleView } from "@/lib/api/providers";
import i18n from "@/i18n";
import { providerHealthKeys } from "@/lib/query/providerHealth";
import { WorkspaceScope, OWNER_SCOPE } from "@/lib/workspaceScope";
import { CheckLine } from "./ConnectionCheck";
import type { DraftCheckControl } from "./useDraftCheck";
import { SavedChecks } from "./SavedChecks";

const mocks = vi.hoisted(() => ({
  network: vi.fn(),
  test: vi.fn(),
  networkApps: [] as string[],
  testApps: [] as string[],
}));
vi.mock("@/hooks/useStreamCheck", () => ({
  useStreamCheck: (app: string) => ({
    checkProvider: (...args: unknown[]) => {
      mocks.networkApps.push(app);
      return mocks.network(...args);
    },
    isChecking: () => false,
  }),
}));
vi.mock("@/hooks/useModelTest", () => ({
  useModelTest: (app: string) => ({
    testProvider: (...args: unknown[]) => {
      mocks.testApps.push(app);
      return mocks.test(...args);
    },
    isTesting: () => false,
  }),
}));
vi.mock("./bundleChecks", () => ({
  supportsConnectivity: () => true,
  supportsModelTest: (resource: { app: string }) => resource.app !== "gemini",
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const bundle = {
  familyId: "family.openai",
  name: "Mixed",
  testApp: "codex",
  enabledApps: ["claude", "codex", "gemini"],
  surfaces: {
    claude: { app: "claude", provider: { id: "p-claude" } },
    codex: { app: "codex", profileId: "codex.custom_http", provider: { id: "p-codex" }, runtime: { modelPolicy: { mode: "passthrough" }, testModel: "gpt-test" } },
    gemini: { app: "gemini", provider: { id: "p-gemini" } },
  },
} as unknown as ProviderBundleView;

let root: Root;
let client: QueryClient;
let container: HTMLElement;
beforeEach(async () => {
  await i18n.changeLanguage("en");
  mocks.network.mockReset().mockResolvedValue({ success: true, httpStatus: 200, responseTimeMs: 40 });
  mocks.test.mockReset().mockResolvedValue({ success: false, httpStatus: 429, errorCategory: "rateLimit" });
  mocks.networkApps.length = 0;
  mocks.testApps.length = 0;
  container = document.body.appendChild(document.createElement("div"));
  client = new QueryClient();
  for (const app of bundle.enabledApps) client.setQueryData(providerHealthKeys.app(app), {});
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
});

async function render(app?: "claude" | "codex" | "gemini", scope = OWNER_SCOPE) {
  await act(async () =>
    root.render(
      <QueryClientProvider client={client}>
        <WorkspaceScope.Provider value={scope}>
          <SavedChecks bundle={bundle} dirty={false} app={app} />
        </WorkspaceScope.Provider>
      </QueryClientProvider>,
    ),
  );
}
function runButtons() {
  return Array.from(container.querySelectorAll("button")).filter((b) => b.textContent === i18n.t("upstreamChecks.run"));
}

it.each([
  ["upstream_response_error", "对方服务出错"],
  ["upstream_response_rate_limit", "被限流"],
  ["upstream_response_auth", "密钥或登录被拒绝"],
  ["upstream_response_quota", "额度已用完"],
])("shows the declared model error for %s without address advice", async (errorCategory, reason) => {
  await i18n.changeLanguage("zh");
  mocks.test.mockResolvedValue({ success: false, httpStatus: 200, errorCategory, message: "private" });
  await render("codex");
  await act(async () => runButtons()[1].click());
  expect(container.textContent).toContain(reason);
  expect(container.textContent).not.toMatch(/private|检查接口地址|无法识别/);
});

it("explains an unreadable model response as an endpoint issue", async () => {
  await i18n.changeLanguage("zh");
  client.setQueryData(providerHealthKeys.app("codex"), {
    "p-codex": { status: "unhealthy", checked_at: "1710000000000", failure_reason: "response", last_error: "private" },
  });
  mocks.test.mockResolvedValue({ success: false, httpStatus: 200, errorCategory: "upstream_response_invalid", message: "private" });
  await render("codex");
  await act(async () => runButtons()[1].click());
  expect(container.textContent).toContain("对方返回的内容无法识别");
  expect(container.textContent).toContain("检查接口地址和接口类型，可能填成了网页地址。");
  expect(container.textContent).not.toMatch(/private|回答没有正常结束/);
});

it("scopes every check to the App shown by the connection dialog", async () => {
  await render("claude");
  const labels = runButtons().map((b) => b.getAttribute("aria-label"));
  expect(labels).toEqual([
    i18n.t("upstreamChecks.networkTitle") + " · Claude",
    i18n.t("upstreamChecks.modelTitle") + " · Claude",
  ]);
  expect(container.querySelector(`[aria-label="${i18n.t("usage.surface")}"]`)).toBeNull();
  await act(async () => runButtons()[0].click());
  await act(async () => runButtons()[1].click());
  expect(mocks.network.mock.calls[0][0]).toBe("p-claude");
  expect(mocks.test.mock.calls[0][0]).toBe("p-claude");
  expect(mocks.networkApps).toEqual(["claude"]);
  expect(mocks.testApps).toEqual(["claude"]);
  expect(container.textContent).toContain(i18n.t("bundleActions.reachable"));
  expect(container.textContent).toContain(i18n.t("usage.serviceFailure.rate_limit"));
  expect(container.textContent).toContain("HTTP 429");
});

it("lets standalone diagnostics pick an App and defaults to the automatic probe App", async () => {
  await render();
  expect(runButtons().every((b) => b.getAttribute("aria-label")!.endsWith(" · Codex"))).toBe(true);
  expect(container.textContent).toContain("gpt-test");
  await act(async () =>
    Array.from(container.querySelectorAll<HTMLButtonElement>(`[aria-label="${i18n.t("usage.surface")}"] button`))
      .find((b) => b.textContent === "Gemini")!
      .click(),
  );
  expect(runButtons().map((b) => b.getAttribute("aria-label"))).toEqual([
    i18n.t("upstreamChecks.networkTitle") + " · Gemini",
  ]);
  expect(container.textContent).not.toContain("gpt-test");
});

it("keeps the original network and rate-limit messages available below the advice", async () => {
  mocks.network.mockResolvedValue({ success: false, errorCategory: "network", message: "DNS lookup failed" });
  mocks.test.mockResolvedValue({ success: false, errorCategory: "rateLimit", message: "Rate limit reached" });
  await render("codex");
  for (const run of runButtons()) await act(async () => run.click());
  expect(Array.from(container.querySelectorAll("details:not([open]) pre"), el => el.textContent))
    .toEqual(["DNS lookup failed", "Rate limit reached"]);
  expect(container.textContent).toContain(i18n.t("health.advice.address"));
  expect(container.textContent).toContain(i18n.t("health.advice.rate_limit"));
});

it("shows why a reachability check failed when there is no translated reason", async () => {
  mocks.network.mockResolvedValue({ success: false, message: "Connection failed: dns error" });
  await render("codex");
  await act(async () => runButtons()[0].click());
  expect(container.textContent).toContain(i18n.t("connection.failed"));
  expect(container.textContent).toContain("Connection failed: dns error");
  const raw = container.querySelector("details");
  expect(raw?.open).toBe(false);
  expect(raw?.querySelector("summary")?.textContent).toBe(i18n.t("connection.viewRaw"));
  expect(raw?.textContent).toContain("dns error");
  expect(container.textContent).toContain(i18n.t("health.advice.unknown"));
  expect(raw?.textContent).not.toContain(i18n.t("health.advice.unknown"));
});

it("shows the saved check and selectable error for the selected interface only", async () => {
  const last = {
    status: "unhealthy", checked_at: "1710000000000", failure_reason: "incomplete",
    last_error: "response ended early", model: "last-model", latency_ms: 317, status_code: 200,
  };
  client.setQueryData(providerHealthKeys.app("codex"), { "p-codex": last });
  client.setQueryData(providerHealthKeys.app("claude"), {
    "p-claude": { ...last, status: "healthy", last_error: null, model: "other-model" },
  });
  await render();
  const detail = () => container.querySelector("section");
  for (const expected of [i18n.t("health.lastCheck"), i18n.t("health.unavailable"),
    i18n.t("usage.serviceFailure.incomplete"), i18n.t("health.advice.incomplete"),
    new Date(Number(last.checked_at)).toLocaleString(), "last-model", "HTTP: 200", "317 ms", last.last_error]) {
    expect(detail()?.textContent).toContain(expected);
  }
  expect(detail()?.querySelector("pre")?.closest("details")?.open).toBe(false);
  expect(detail()?.querySelector("pre")?.classList.contains("select-text")).toBe(true);
  for (const app of ["Claude", "Gemini"]) {
    await act(async () => Array.from(container.querySelectorAll<HTMLButtonElement>(`[aria-label="${i18n.t("usage.surface")}"] button`))
      .find(b => b.textContent === app)!.click());
    expect(container.textContent).not.toContain(last.last_error);
    if (app === "Claude") {
      expect(detail()?.textContent).toContain("other-model");
      expect(detail()?.textContent).toContain(i18n.t("health.operational"));
    } else expect(detail()).toBeNull();
  }
});

it("keeps historical errors and unauthorized actions out of tenant diagnostics", async () => {
  client.setQueryData(providerHealthKeys.app("codex"), { "p-codex": {
    checked_at: "1710000000000", status: "unhealthy", failure_reason: "quota", last_error: "private detail",
  } });
  await render("codex", { role: "tenant", commands: new Set(["get_provider_health"]) });
  expect(container.textContent).toContain(i18n.t("usage.serviceFailure.quota"));
  expect(container.innerHTML).not.toContain("private detail");
  expect(runButtons()).toHaveLength(0);
});

it("uses endpoint advice for invalid draft test responses", async () => {
  await i18n.changeLanguage("zh");
  await act(async () => root.render(<CheckLine check={{ warnings: [] } as unknown as DraftCheckControl}
    probe="request" result={{ app: "codex", outcome: "upstream", models: [], latencyMs: 1,
      upstreamChecked: true, failureReason: "response", profileId: "codex.custom_http", message: "private" }} />));
  expect(container.textContent).toContain("对方返回的内容无法识别");
  expect(container.textContent).toContain("检查接口地址和接口类型，可能填成了网页地址。");
  expect(container.textContent).not.toContain("private");
});
