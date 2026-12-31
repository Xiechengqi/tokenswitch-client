import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { getWebRuntimeContext } from "@/lib/runtime";
import { CLIENT_MOVED_EVENT } from "@/lib/backupFiles";
import App from "./App";

const rendered = vi.hoisted(() => vi.fn());
vi.mock("@/ServerApp", () => ({
  default: () => {
    rendered(i18n.language);
    return <span>{i18n.t("common.settings")}</span>;
  },
}));
vi.mock("@/lib/runtime", async (importOriginal) => ({
  ...await importOriginal<typeof import("@/lib/runtime")>(),
  getWebRuntimeContext: vi.fn(),
}));

let root: Root;
let container: HTMLDivElement;
const loadContext = vi.mocked(getWebRuntimeContext);

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  history.replaceState(null, "", "/?embed=1&view=providers");
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  history.replaceState(null, "", "/");
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function openConsole() {
  await act(async () => root.render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  ));
}

// A standalone Router ticket exchange restores "/" before loading context.
describe.each([
  { entry: "standalone owner", url: "/", workspaceRole: null },
  { entry: "embedded owner", url: "/?embed=1&view=providers", workspaceRole: null },
  { entry: "standalone tenant", url: "/", workspaceRole: "tenant" as const },
])("$entry console", ({ url, workspaceRole }) => {
  it.each(["zh", "zh-TW", "ja", "en"])("uses saved language %s on the first render", async (language) => {
    history.replaceState(null, "", url);
    await i18n.changeLanguage(language === "en" ? "zh" : "en");
    loadContext.mockResolvedValue({
      mode: "local-admin", status: "authenticated", workspaceRole, runtime: { language },
    });
    await openConsole();
    expect(rendered).toHaveBeenNthCalledWith(1, language);
    expect(container.textContent).toBe(i18n.t("common.settings", { lng: language }));
    expect(document.documentElement.lang).toBe(language);
    expect(loadContext).toHaveBeenCalledTimes(1);
  });
});

it("does not reset an in-progress language change on a focus refresh", async () => {
  loadContext.mockResolvedValue({ mode: "local-admin", runtime: { language: "zh" } });
  await openConsole();
  await act(async () => { await i18n.changeLanguage("ja"); });
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(loadContext).toHaveBeenCalledTimes(2);
  expect(i18n.language).toBe("ja");
});

it("keeps the initial preference with older Clients that omit the language", async () => {
  loadContext.mockResolvedValue({ mode: "local-admin" });
  await openConsole();
  expect(rendered).toHaveBeenNthCalledWith(1, "en");
});

it("points to the original URL while the Client becomes another installation", async () => {
  loadContext.mockResolvedValue({ mode: "local-admin" });
  await openConsole();
  await act(async () => {
    window.dispatchEvent(new CustomEvent(CLIENT_MOVED_EVENT, {
      detail: { url: "https://old.example.com", ownerEmail: "owner@example.com" },
    }));
  });
  expect(container.querySelector("a")?.getAttribute("href")).toBe("https://old.example.com");
  expect(container.textContent).toContain("Sign-in email: owner@example.com");
  // The old console must not keep asking a Client that is restarting.
  loadContext.mockClear();
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(loadContext).not.toHaveBeenCalled();
});
