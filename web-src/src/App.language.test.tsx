import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import * as embedded from "@/lib/embeddedAuth";
import { toast } from "sonner";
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

describe("startup language loading", () => {
  const japanese = i18n.getResourceBundle("ja", "translation");
  const chinese = i18n.getResourceBundle("zh", "translation");
  let finishContext: (language: string) => void;

  beforeEach(() => {
    history.replaceState(null, "", "/");
    i18n.removeResourceBundle("ja", "translation");
    i18n.removeResourceBundle("zh", "translation");
    loadContext.mockImplementation(() => new Promise(resolve => {
      finishContext = language => resolve({ mode: "local-admin", runtime: { language } });
    }));
  });

  afterEach(() => {
    vi.restoreAllMocks();
    vi.doUnmock("./i18n/server-locales/ja.json");
    vi.doUnmock("./i18n/server-locales/zh.json");
    i18n.addResourceBundle("ja", "translation", japanese);
    i18n.addResourceBundle("zh", "translation", chinese);
    localStorage.removeItem("language");
  });

  function expectSpinner() {
    expect(container.textContent).toBe("");
    expect(container.querySelector('[aria-busy="true"] .animate-spin')).toBeTruthy();
    expect(rendered).not.toHaveBeenCalled();
  }

  it("shows only a spinner until both context and translations arrive", async () => {
    let finish!: () => void;
    const ready = new Promise<void>(resolve => { finish = resolve; });
    vi.doMock("./i18n/server-locales/zh.json", async () => {
      await ready;
      return { default: chinese };
    });
    await openConsole();
    expectSpinner();
    await act(async () => finishContext("zh"));
    expectSpinner();
    await act(async () => { finish(); await vi.dynamicImportSettled(); });
    expect(rendered).toHaveBeenNthCalledWith(1, "zh");
  });

  it("prefetches the saved preference ahead of context and switches directly to the workspace language", async () => {
    localStorage.setItem("language", "ja");
    vi.spyOn(navigator, "language", "get").mockReturnValue("zh-CN");
    const load = vi.fn(() => ({ default: japanese }));
    vi.doMock("./i18n/server-locales/ja.json", load);
    await openConsole();
    await vi.dynamicImportSettled();
    expect(loadContext).toHaveBeenCalledOnce();
    expect(load).toHaveBeenCalledOnce();
    expect(i18n.hasResourceBundle("zh", "translation")).toBe(false);
    expect(i18n.language).toBe("en");
    await act(async () => { finishContext("zh"); await vi.dynamicImportSettled(); });
    expect(rendered).toHaveBeenNthCalledWith(1, "zh");
  });

  it("keeps the prefetched language when an older Client omits the workspace preference", async () => {
    localStorage.setItem("language", "ja");
    await openConsole();
    await vi.dynamicImportSettled();
    await act(async () => finishContext(""));
    expect(rendered).toHaveBeenNthCalledWith(1, "ja");
  });

  it("silently retries a failed browser-language prefetch when that language is needed", async () => {
    vi.spyOn(navigator, "language", "get").mockReturnValue("ja-JP");
    const notify = vi.spyOn(toast, "error");
    const load = vi.fn().mockImplementationOnce(() => { throw new Error("offline"); })
      .mockReturnValue({ default: japanese });
    vi.doMock("./i18n/server-locales/ja.json", load);
    await openConsole();
    await vi.dynamicImportSettled();
    expect(load).toHaveBeenCalledOnce();
    expect(notify).not.toHaveBeenCalled();
    await act(async () => { finishContext("ja"); await vi.dynamicImportSettled(); });
    expect(load).toHaveBeenCalledTimes(2);
    expect(rendered).toHaveBeenNthCalledWith(1, "ja");
    expect(notify).not.toHaveBeenCalled();
  });

  it("only prefetches the embedded policy locale supplied by the Router", async () => {
    localStorage.setItem("language", "ja");
    history.replaceState(null, "", "/?embed=1&policyBundle=b&policyShare=s&policyLocale=zh");
    vi.spyOn(embedded, "embeddedParentOrigin").mockReturnValue("https://router.example");
    await openConsole();
    await vi.dynamicImportSettled();
    expect(i18n.hasResourceBundle("zh", "translation")).toBe(true);
    expect(i18n.hasResourceBundle("ja", "translation")).toBe(false);
    expectSpinner();
  });

  it("uses the local language for a readable error and retries without exposing internal details", async () => {
    localStorage.setItem("language", "zh");
    loadContext.mockRejectedValueOnce(new Error("runtime"));
    await openConsole();
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(container.textContent).not.toMatch(/runtime/i);
    expect(container.textContent).toContain(chinese.server.common.loadFailed);
    await act(async () => container.querySelector("button")!.click());
    expectSpinner();
    await act(async () => finishContext("zh"));
    expect(rendered).toHaveBeenCalledWith("zh");
  });
});
