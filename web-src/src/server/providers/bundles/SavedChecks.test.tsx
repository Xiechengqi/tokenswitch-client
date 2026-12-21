import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ProviderBundleView } from "@/lib/api/providers";
import i18n from "@/i18n";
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
    codex: { app: "codex", provider: { id: "p-codex" }, runtime: { modelPolicy: { mode: "passthrough" }, testModel: "gpt-test" } },
    gemini: { app: "gemini", provider: { id: "p-gemini" } },
  },
} as unknown as ProviderBundleView;

let root: Root;
let container: HTMLElement;
beforeEach(async () => {
  await i18n.changeLanguage("en");
  mocks.network.mockReset().mockResolvedValue({ success: true, httpStatus: 200, responseTimeMs: 40 });
  mocks.test.mockReset().mockResolvedValue({ success: false, httpStatus: 429, errorCategory: "rateLimit" });
  mocks.networkApps.length = 0;
  mocks.testApps.length = 0;
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

async function render(app?: "claude" | "codex" | "gemini") {
  await act(async () =>
    root.render(
      <QueryClientProvider client={new QueryClient()}>
        <SavedChecks bundle={bundle} dirty={false} app={app} />
      </QueryClientProvider>,
    ),
  );
}
function runButtons() {
  return Array.from(container.querySelectorAll("button")).filter((b) => b.textContent === i18n.t("upstreamChecks.run"));
}

it("scopes every check to the App shown by the connection dialog", async () => {
  await render("claude");
  const labels = runButtons().map((b) => b.getAttribute("aria-label"));
  expect(labels).toEqual([
    i18n.t("upstreamChecks.networkTitle") + " · Claude",
    i18n.t("upstreamChecks.modelTitle") + " · Claude",
  ]);
  expect(container.querySelector('[aria-label="App"]')).toBeNull();
  await act(async () => runButtons()[0].click());
  await act(async () => runButtons()[1].click());
  expect(mocks.network.mock.calls[0][0]).toBe("p-claude");
  expect(mocks.test.mock.calls[0][0]).toBe("p-claude");
  expect(mocks.networkApps).toEqual(["claude"]);
  expect(mocks.testApps).toEqual(["claude"]);
  expect(container.textContent).toContain(i18n.t("bundleActions.reachable"));
  expect(container.textContent).toContain(i18n.t("bundleActions.rateLimit"));
  expect(container.textContent).toContain("HTTP 429");
});

it("lets standalone diagnostics pick an App and defaults to the automatic probe App", async () => {
  await render();
  expect(runButtons().every((b) => b.getAttribute("aria-label")!.endsWith(" · Codex"))).toBe(true);
  expect(container.textContent).toContain("gpt-test");
  await act(async () =>
    Array.from(container.querySelectorAll<HTMLButtonElement>('[aria-label="App"] button'))
      .find((b) => b.textContent === "Gemini")!
      .click(),
  );
  expect(runButtons().map((b) => b.getAttribute("aria-label"))).toEqual([
    i18n.t("upstreamChecks.networkTitle") + " · Gemini",
  ]);
  expect(container.textContent).not.toContain("gpt-test");
});

it("shows why a reachability check failed when there is no translated reason", async () => {
  mocks.network.mockResolvedValue({ success: false, message: "Connection failed: dns error" });
  await render("codex");
  await act(async () => runButtons()[0].click());
  expect(container.textContent).toContain(i18n.t("connection.failed"));
  expect(container.textContent).toContain("Connection failed: dns error");
});
