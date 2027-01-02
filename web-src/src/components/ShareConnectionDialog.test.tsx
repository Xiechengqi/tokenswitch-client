import { parseEnv } from "node:util";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { usageApi } from "@/lib/api/usage";
import { shareKeys } from "@/lib/query/share";
import { providerBundleKeys } from "@/lib/query/providerBundles";
import type { UsageRequest } from "@/types/usage";
import i18n from "@/i18n";
import { WorkspaceScope } from "@/lib/workspaceScope";
import { shareApi, type ShareRecord, type ConnectInfo } from "@/lib/api/share";
import { canConnect, configuration, shareLink } from "@/lib/shareConnection";
import type { ProviderBundleView, ProviderRuntimePlan } from "@/lib/api/providers";
import { ShareConnectionDialog } from "./ShareConnectionDialog";
import { useConnectionModels } from "./useConnectionModels";
vi.mock("@/lib/api/auth", () => ({ isRemoteWebMode: () => auth.remote }));
const auth = vi.hoisted(() => ({
  actor: "session",
  remote: true,
  send: vi.fn(),
}));
vi.mock("@/lib/routerAuth", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/routerAuth")>()),
  readRouterAccessToken: () => auth.actor,
  routerAuthFetch: auth.send,
}));
const host = "alpha--client";
const base = "https://alpha--client.example.com";
const info: ConnectInfo = {
  shareId: "s&1",
  subdomain: host,
  tunnelUrl: base,
  routerDomain: "example.com",
  note: "",
  snippets: [
    {
      app: "codex",
      title: "Codex",
      env: {
        OPENAI_BASE_URL: base + "/v1",
        OPENAI_API_KEY: "<user_api_token>",
      },
    },
    {
      app: "claude",
      title: "Claude",
      env: {
        ANTHROPIC_BASE_URL: base,
        ANTHROPIC_AUTH_TOKEN: "<user_api_token>",
      },
    },
  ],
};
const share = {
  id: info.shareId,
  status: "active",
  routerSync: { status: "synced" },
  ownerEmail: "test@example.com",
  subdomain: host,
  apiKey: "never-use-this",
} as ShareRecord;
let root: Root, client: QueryClient;
const copy = vi.fn();
const close = vi.fn();
beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("en");
  auth.actor = "session";
  auth.remote = true;
  vi.spyOn(usageApi, "requests").mockResolvedValue(page());
  vi.spyOn(shareApi, "getConnectInfo").mockResolvedValue(info);
  Object.defineProperty(navigator, "clipboard", {
    value: { writeText: copy },
    configurable: true,
  });
  root = createRoot(document.body.appendChild(document.createElement("div")));
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(navigator, "clipboard");
});
async function render(tenant = false, bundle?: ProviderBundleView, diagnose?: boolean) {
  await act(async () =>
    root.render(
      <QueryClientProvider client={client}>
        <WorkspaceScope.Provider value={{ role: tenant ? "tenant" : "owner", commands: null }}>
          <ShareConnectionDialog
            share={share} close={close} bundle={bundle} diagnose={diagnose}
            diagnostics={diagnose !== undefined && <div>Health details</div>}
          />
        </WorkspaceScope.Provider>
      </QueryClientProvider>,
    ),
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 10));
  });
}
function button(label: string) {
  const node = Array.from(document.querySelectorAll("button")).find(
    (b) => b.getAttribute("aria-label") === label || b.textContent === label,
  );
  if (!node) throw new Error("Missing " + label);
  return node;
}
it("uses the saved app URL, separates the public link and quotes shell secrets", () => {
  expect(canConnect(share)).toBe(true);
  for (const status of ["pending", "rejected", "local_only"] as const)
    expect(canConnect({ ...share, routerSync: { status } })).toBe(false);
  expect(shareLink(info)).toBe("https://example.com/?focusKind=share&focusId=s%261");
  expect(configuration(info, info.snippets[0]).steps[0].content).toContain(base + "/v1/models");
  expect(configuration(info, info.snippets[1], { once: true, key: "a'b" }).steps[0].content).toContain("'a'\\''b'");
});
it("dismisses the connection dialog only when clicking outside its content", async () => {
  await render();
  const content = document.querySelector<HTMLElement>('[role="dialog"]')!;
  const overlay = content.previousElementSibling as HTMLElement;
  for (const target of [content, overlay]) {
    await act(async () => {
      target.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
      target.click();
    });
    expect(close).toHaveBeenCalledTimes(target === content ? 0 : 1);
  }
});
it("never requests a key on mount and clears it when changing apps", async () => {
  await render();
  expect(auth.send).not.toHaveBeenCalled();
  expect(document.body.textContent).not.toContain(share.apiKey);
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "example-secret" }));
  await act(async () => button("Show API key").click());
  expect(document.body.textContent).toContain("example-secret");
  expect(
    JSON.stringify(client.getQueryData(["share", "connect-info", share.id, share.configRevision])),
  ).not.toContain("example-secret");
  await act(async () => button("Claude Code").click());
  expect(document.body.textContent).not.toContain("example-secret");
  await act(async () => button("Copy share link").click());
  expect(copy).toHaveBeenCalledWith(shareLink(info));
  expect(document.body.textContent).toContain(i18n.t("share.invite.linkHint"));
});
it("isolates diagnostics, secrets and model results across app switches", async () => {
  await render();
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "visible-only" }));
  await act(async () => button("Show API key").click());
  await act(async () => button(i18n.t("bundleActions.diagnostics")).click());
  expect(document.body.textContent).not.toContain("visible-only");
  expect(auth.send).toHaveBeenCalledTimes(1);
  auth.send.mockResolvedValueOnce(Response.json({ success: true, durationMs: 54, status: 200 }));
  await act(async () => button(i18n.t("connection.start")).click());
  expect(JSON.parse(auth.send.mock.calls[1][1].body)).toMatchObject({ action: "test", app: "codex" });
  expect(document.body.textContent).toContain("HTTP 200");
  await act(async () => button("Claude Code").click());
  expect(document.body.textContent).not.toContain("HTTP 200");
  auth.send.mockResolvedValueOnce(
    Response.json({ apps: [{ app: "claude", state: "ready", models: [{ id: "example-model" }] }] }),
  );
  await act(async () => button(i18n.t("connection.models")).click());
  expect(document.body.textContent).toContain("example-model");
  await act(async () => button("Codex").click());
  expect(document.body.textContent).not.toContain("example-model");
  expect(document.body.textContent).not.toContain("visible-only");
});

it("copies a Share key using only the existing session", async () => {
  await render();
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "verified-key", shareScoped: true }));
  await act(async () => button(i18n.t("common.copy") + " API Key").click());
  expect(auth.send).toHaveBeenCalledTimes(1);
  expect(document.querySelector('[autocomplete="one-time-code"]')).toBeNull();
  expect(document.body.textContent).toContain(i18n.t("connection.shareSecret"));
  const [path, init] = auth.send.mock.calls[0];
  expect(path).toBe("/web-api/router/share-connection");
  expect(JSON.parse(init.body)).toEqual({
    action: "key",
    app: "codex",
    shareId: info.shareId,
    subdomain: host,
  });
  expect(copy).toHaveBeenCalledWith("verified-key");
  expect(document.body.textContent).not.toContain("verified-key");
});
it("drops delayed secrets after an account switch", async () => {
  await render();
  auth.send.mockImplementationOnce(async () => {
    auth.actor = "another";
    return Response.json({ apiToken: "late-secret" });
  });
  await act(async () => button(i18n.t("common.copy") + " API Key").click());
  expect(copy).not.toHaveBeenCalled();
  expect(document.body.textContent).not.toContain("late-secret");
});
function password() {
  return document.querySelector<HTMLInputElement>('input[type="password"]')!;
}
function commandButton(index = 1) {
  return document.querySelectorAll("pre")[index].parentElement!.querySelector("button")!;
}
function fill(value: string) {
  return typeInto(password(), value);
}

it("shows local setup and only inserts a pasted key on copy", async () => {
  auth.remote = false;
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  const writes = vi.spyOn(Storage.prototype, "setItem");
  await render();
  const link = document.querySelector("a")!;
  expect(link.href).toBe(shareLink(info));
  expect(link.target).toBe("_blank");
  expect(password().autocomplete).toBe("new-password");
  expect(password().hasAttribute("data-1p-ignore")).toBe(true);
  expect(password().getAttribute("data-lpignore")).toBe("true");
  expect(password().matches("[name], [id]")).toBe(false);
  expect(document.body.textContent).toContain("1. Write to ~/.codex/config.toml");
  expect(document.body.textContent).toContain("2. Write to ~/.codex/.env");
  expect(document.body.textContent).toContain("3. " + i18n.t("connection.terminal"));
  expect(document.body.textContent).toContain(i18n.t("connection.replace"));
  expect(document.querySelector("details")?.open).toBe(false);
  await act(async () => commandButton().click());
  expect(copy).toHaveBeenLastCalledWith("TOKENSWITCH_API_KEY='your-key'");

  const value = "fake-local-example";
  await fill("  " + value + "\t ");
  expect(document.body.innerHTML).not.toContain(value);
  expect(document.querySelectorAll("pre")[1].textContent).toContain("••••••••");
  await act(async () => commandButton().click());
  expect(copy).toHaveBeenLastCalledWith("TOKENSWITCH_API_KEY='" + value + "'");
  await act(async () => {
    const select = document.querySelector("select")!;
    select.value = "windows";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    document.querySelector("summary")!.click();
  });
  expect(document.body.textContent).toContain("1. Write to %USERPROFILE%\\.codex\\config.toml");
  expect(document.body.textContent).toContain("2. Write to %USERPROFILE%\\.codex\\.env");
  await act(async () => commandButton(3).click());
  expect(copy).toHaveBeenLastCalledWith(`curl.exe -fsS '${base}/v1/models' -H 'Authorization: Bearer ${value}'`);
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(document.querySelector("pre")!.textContent);
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining(`model_catalog_url = "${base}/v1/models"`));
  expect(document.body.innerHTML).not.toContain(value);
  expect(location.href).not.toContain(value);
  expect(fetch).not.toHaveBeenCalled();
  expect(auth.send).not.toHaveBeenCalled();
  expect(shareApi.getConnectInfo).toHaveBeenCalledExactlyOnceWith(share.id);
  expect(JSON.stringify([writes.mock.calls, localStorage, sessionStorage, client.getQueriesData({})])).not.toContain(value);
});

it("treats whitespace-only local input as an empty key", async () => {
  auth.remote = false;
  await render();
  await fill("example");
  await fill("   \t ");
  expect(document.body.textContent).toContain(i18n.t("connection.replace"));
  expect(document.querySelectorAll("pre")[1].textContent).toContain("your-key");
  await act(async () => commandButton().click());
  expect(copy).toHaveBeenLastCalledWith("TOKENSWITCH_API_KEY='your-key'");
});

it("shows both sign-in paths only for Gemini CLI", async () => {
  vi.mocked(shareApi.getConnectInfo).mockResolvedValue({
    ...info,
    snippets: [...info.snippets, { app: "gemini", title: "Gemini", env: { GOOGLE_GEMINI_BASE_URL: base } }],
  });
  await render();
  expect(document.body.textContent).not.toContain("/auth");
  await act(async () => button("Gemini CLI").click());
  expect(document.body.textContent).toContain("1. Write to ~/.gemini/settings.json");
  expect(document.body.textContent).toContain("2. Write to ~/.gemini/.env");
  expect(document.body.textContent).toContain(i18n.t("connection.geminiProject"));
  expect(document.body.textContent).toContain("/auth");
  expect(document.body.textContent).not.toContain("press Enter twice");
  await act(async () => button(i18n.t("connection.once")).click());
  expect(document.body.textContent).not.toContain(i18n.t("connection.geminiProject"));
  expect(document.body.textContent).toContain("press Enter twice");
  expect(document.body.textContent).toContain("Use Gemini API Key");
  expect(document.body.textContent).toContain("/auth");
  await act(async () => button("Claude Code").click());
  expect(document.body.textContent).not.toContain("/auth");
});

it("keeps setup choices across apps and systems only while the dialog is open", async () => {
  auth.remote = false;
  await render();
  const once = () => button(i18n.t("connection.once"));
  const saved = () => button(i18n.t("connection.saved"));
  expect(saved().getAttribute("aria-pressed")).toBe("true");
  expect(document.body.textContent).toContain(i18n.t("connection.undoCodex"));
  expect(document.body.textContent).toContain("restore its previous value");
  await fill("example-local");
  await act(async () => once().click());
  expect(once().getAttribute("aria-pressed")).toBe("true");
  expect(document.body.textContent).not.toContain("config.toml");
  expect(document.querySelectorAll("pre")).toHaveLength(2); // Includes Other tools.
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining("export TOKENSWITCH_ONCE_KEY='example-local'"));
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining(`model_providers.tokenswitch.model_catalog_url=${base}/v1/models'`));
  await act(async () => {
    const select = document.querySelector("select")!;
    select.value = "windows";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(document.querySelector("pre")!.textContent).toContain("$env:TOKENSWITCH_ONCE_KEY='••••••••'");
  await act(async () => button("Claude Code").click());
  expect(once().getAttribute("aria-pressed")).toBe("true");
  expect(document.body.textContent).toContain(i18n.t("connection.claudePriority"));
  expect(document.querySelector("pre")!.textContent).toContain("$env:ANTHROPIC_AUTH_TOKEN='your-key'");
  await act(async () => saved().click());
  expect(document.body.textContent).toContain("1. Write to %USERPROFILE%\\.claude\\settings.json");
  expect(document.body.textContent).not.toContain(i18n.t("connection.claudePriority"));
  await act(async () => once().click());
  await act(async () => root.render(null));
  await render();
  expect(saved().getAttribute("aria-pressed")).toBe("true");
});

it("fetches keys only for secret steps and marks only the copied step", async () => {
  vi.mocked(shareApi.getConnectInfo).mockResolvedValue({
    ...info,
    snippets: [...info.snippets, { app: "gemini", title: "Gemini", env: { GOOGLE_GEMINI_BASE_URL: base } }],
  });
  await render();
  const marked = (index: number) => !!commandButton(index).querySelector(".text-success");
  await act(async () => commandButton(2).click());
  expect(copy).toHaveBeenLastCalledWith("codex");
  expect(marked(2)).toBe(true);
  expect(marked(0)).toBe(false);
  await act(async () => commandButton(0).click());
  expect(marked(0)).toBe(true);
  expect(marked(2)).toBe(false);
  await act(async () => button("Gemini CLI").click());
  await act(async () => commandButton(0).click());
  expect(JSON.parse(copy.mock.lastCall![0]).security.auth.selectedType).toBe("gemini-api-key");
  expect(auth.send).not.toHaveBeenCalled();
  expect(commandButton(1).textContent).toBe(i18n.t("connection.withKey"));
  const value = "example'copy";
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: value }));
  await act(async () => commandButton(1).click());
  expect(parseEnv(copy.mock.lastCall![0]).GEMINI_API_KEY).toBe(value);
  expect(marked(0)).toBe(false);
  expect(marked(1)).toBe(true);
  await act(async () => button("Claude Code").click());
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: value }));
  await act(async () => commandButton(0).click());
  expect(JSON.parse(copy.mock.lastCall![0]).env.ANTHROPIC_AUTH_TOKEN).toBe(value);
  expect(document.querySelector("pre")!.textContent).toContain("••••••••");
  expect(document.body.innerHTML).not.toContain(value);
  await act(async () => button(i18n.t("connection.once")).click());
  expect(marked(0)).toBe(false);
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "example-once" }));
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining("export ANTHROPIC_AUTH_TOKEN='example-once'"));
  expect(auth.send).toHaveBeenCalledTimes(3);
  expect(document.body.innerHTML).not.toContain("example-once");
  expect(JSON.stringify([localStorage, sessionStorage, client.getQueriesData({})])).not.toContain(value);
});

it("drops a pending file copy on sign-out", async () => {
  await render();
  let finish!: (response: Response) => void;
  auth.send.mockImplementationOnce(() => new Promise<Response>((resolve) => { finish = resolve; }));
  await act(async () => commandButton().click());
  await act(async () => { window.dispatchEvent(new Event("tokenswitch-client-auth-expired")); });
  await act(async () => finish(Response.json({ apiToken: "late-file" })));
  expect(close).toHaveBeenCalledOnce();
  expect(copy).not.toHaveBeenCalled();
  expect(document.body.textContent).not.toContain("late-file");
});

it("puts local diagnostics first only when opened from the health badge", async () => {
  auth.remote = false;
  for (const diagnose of [true, false]) {
    await render(false, undefined, diagnose);
    const text = document.body.textContent!;
    expect(text).toContain("Health details");
    expect(text).toContain(i18n.t("connection.setup"));
    expect(text.indexOf("Health details") < text.indexOf(i18n.t("connection.setup"))).toBe(diagnose);
  }
});

it("clears the local key on app switch, session change and close", async () => {
  auth.remote = false;
  await render();
  await fill("first");
  await act(async () => button("Claude Code").click());
  expect(password().value).toBe("");
  await act(async () => button("Codex").click());
  expect(password().value).toBe("");
  await fill("second");
  await act(async () => { window.dispatchEvent(new StorageEvent("storage", { key: "tokenswitch_client_token" })); });
  expect(close).toHaveBeenCalledOnce();
  expect(password().value).toBe("");
  await fill("third");
  await act(async () => { window.dispatchEvent(new Event("tokenswitch-client-auth-expired")); });
  expect(password().value).toBe("");
  await fill("fourth");
  close.mockImplementationOnce(() => root.render(null));
  await act(async () => button(i18n.t("common.close")).click());
  expect(password()).toBeNull();
  await render();
  expect(password().value).toBe("");
});

it("copies remote steps on demand and hides a revealed key on blur or after 30 seconds", async () => {
  await render();
  await act(async () => commandButton(0).click());
  expect(auth.send).not.toHaveBeenCalled();
  auth.send.mockImplementation(async () => Response.json({ apiToken: "fake-remote-example" }));
  await act(async () => commandButton().click());
  expect(copy).toHaveBeenLastCalledWith("TOKENSWITCH_API_KEY='fake-remote-example'");
  expect(document.body.textContent).not.toContain("fake-remote-example");
  vi.useFakeTimers();
  try {
    await act(async () => button("Show API key").click());
    await act(async () => { window.dispatchEvent(new Event("blur")); });
    expect(document.body.textContent).not.toContain("fake-remote-example");
    await act(async () => button("Show API key").click());
    await act(async () => { vi.advanceTimersByTime(29999); });
    expect(document.body.textContent).toContain("fake-remote-example");
    await act(async () => { vi.advanceTimersByTime(1); });
    expect(document.body.textContent).not.toContain("fake-remote-example");
  } finally {
    vi.useRealTimers();
    auth.send.mockReset();
  }
});

it("keeps tenant windows outside owner controls", async () => {
  await render(true);
  expect(document.body.textContent).toContain(base);
  expect(document.querySelector("a")?.href).toBe(shareLink(info));
  expect(document.body.textContent).not.toContain("My API key");
  expect(document.querySelector("input")).toBeNull();
  expect(document.body.textContent).toContain(i18n.t("connection.tenant"));
  expect(document.querySelectorAll("pre")).toHaveLength(4);
  await act(async () => commandButton().click());
  expect(copy).toHaveBeenCalledWith("TOKENSWITCH_API_KEY='your-key'");
  expect(auth.send).not.toHaveBeenCalled();
});

it("allows closing the dialog without a keyboard", async () => {
  await render();
  await act(async () => button(i18n.t("common.close")).click());
  expect(close).toHaveBeenCalledOnce();
});

function zenBundle(testModel?: string) {
  return {
    familyId: "family.opencode_zen", name: "Zen", revision: 4,
    surfaces: { codex: {
      provider: { id: "zen" }, runtime: { modelPolicy: { mode: "passthrough" }, testModel },
    } },
  } as unknown as ProviderBundleView;
}

it("loads Zen choices without generating and submits only an explicitly chosen ID", async () => {
  await render(false, zenBundle());
  expect(auth.send).not.toHaveBeenCalled();
  const id = "b".repeat(64);
  auth.send.mockResolvedValueOnce(Response.json({
    providerId: "zen", choices: [{ id, probe: { requestedModel: "one-free" } }],
  }));
  await act(async () => button(i18n.t("connection.test")).click());
  expect(auth.send).toHaveBeenCalledTimes(1);
  expect(JSON.parse(auth.send.mock.calls[0][1].body).action).toBe("zenTestProbes");
  const start = button(i18n.t("connection.start"));
  expect(start.disabled).toBe(true);
  const menu = document.querySelector("select")!;
  expect(menu.textContent).toContain("one-free");
  await act(async () => {
    menu.value = id;
    menu.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(start.disabled).toBe(false);
  auth.send.mockResolvedValueOnce(Response.json({ success: true, status: 200, durationMs: 18 }));
  await act(async () => start.click());
  expect(JSON.parse(auth.send.mock.calls[1][1].body)).toEqual({
    action: "test", zenProbeId: id, app: "codex", shareId: info.shareId, subdomain: host,
  });
  expect(document.body.textContent).toContain("HTTP 200");
  auth.send.mockResolvedValueOnce(Response.json({ success: false, status: 429, durationMs: 18 }));
  await act(async () => start.click());
  expect(document.body.textContent).toContain("HTTP 429");
  expect(menu.value).toBe(id);
  auth.send.mockResolvedValueOnce(Response.json({}, { status: 503 }));
  await act(async () => start.click());
  expect(document.body.textContent).toContain("HTTP 503");
  expect(menu.value).toBe(id);
  auth.send.mockResolvedValueOnce(Response.json({}, { status: 409 }));
  await act(async () => start.click());
  expect(document.body.textContent).toContain(i18n.t("connection.zenUnavailable"));
  expect(document.body.textContent).not.toContain("HTTP 200");
  expect(start.disabled).toBe(true);
});

it("does not replace a configured Zen test model", async () => {
  await render(false, zenBundle("saved-free"));
  auth.send.mockResolvedValueOnce(Response.json({ success: true, status: 200, durationMs: 12 }));
  await act(async () => button(i18n.t("connection.test")).click());
  expect(auth.send).toHaveBeenCalledTimes(1);
  expect(JSON.parse(auth.send.mock.calls[0][1].body)).toEqual({
    action: "test", app: "codex", shareId: info.shareId, subdomain: host,
  });
});

it("opens diagnostics on the saved test interface", async () => {
  auth.remote = false;
  await render(false, { testApp: "claude", surfaces: {} } as ProviderBundleView, true);
  expect(button("Claude Code").getAttribute("aria-pressed")).toBe("true");
});

const failed = {
  app: "codex", shareId: share.id, requestId: "new", startedAtMs: 101, statusCode: 502,
  bundleId: "b", supportedApps: ["codex"], outcome: "upstream_error",
  failureClass: "service", serviceFailureReason: "network", profileId: "codex.custom_http",
} as UsageRequest;

function page(...data: UsageRequest[]) {
  return { data, meta: { generatedAtMs: 100, fromMs: 0, toMs: 101, total: data.length } };
}

function route() {
  return Array.from(document.querySelectorAll('[role="listitem"]'), node => node.getAttribute("aria-label"));
}

async function diagnostics() {
  client.setDefaultOptions({ queries: { staleTime: Infinity, retry: false } });
  client.setQueryData(providerBundleKeys.all, [{ id: "b", familyId: "family.custom_http", surfaces: {} }]);
  client.setQueryData(shareKeys.list(), [{ ...share, bindings: { codex: "b" } }]);
  await render(false, undefined, true);
}

async function start(status?: number, success = false) {
  auth.send.mockResolvedValueOnce(Response.json({ success, status, durationMs: 76, failure: "tokenswitch_internal" }));
  await act(async () => button(i18n.t("connection.start")).click());
}

it("waits for a newer matching failure, ignoring old, unrelated and pending requests", async () => {
  const old = { ...failed, startedAtMs: 99, requestId: "old", serviceFailureReason: "auth" } as UsageRequest;
  const unrelated = [old, { ...failed, statusCode: 400 }, { ...failed, shareId: "other" },
    { ...failed, app: "claude" }, { ...failed, outcome: "pending" }] as UsageRequest[];
  const requests = vi.mocked(usageApi.requests).mockResolvedValueOnce(page(old))
    .mockResolvedValueOnce(page(...unrelated)).mockResolvedValue(page(...unrelated, failed));
  await diagnostics();
  vi.useFakeTimers();
  await start(502);
  expect(requests.mock.calls[0][0]).toEqual({ shareId: share.id, app: "codex" });
  expect(requests.mock.invocationCallOrder[0]).toBeLessThan(auth.send.mock.invocationCallOrder[0]);
  expect(button(i18n.t("connection.testing")).disabled).toBe(true);
  expect(route()).toEqual(["Router", "Client", host].map(name => name + " · " + i18n.t("connection.testing")));
  await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
  expect(document.body.textContent).toContain(i18n.t("usage.serviceFailure.network"));
  expect(document.body.textContent).toContain(i18n.t("health.advice.address"));
  expect(document.body.textContent).toContain("76 ms");
  expect(document.body.textContent).not.toContain("tokenswitch_internal");
  expect(button(i18n.t("usage.openService"))).toBeTruthy();
  expect(route()).toEqual([passed("Router"), passed("Client"), broken(host)]);
  expect(auth.send).toHaveBeenCalledOnce();
});

const passed = (name: string) => name + " · " + i18n.t("connection.stagePassed");
const broken = (name: string) => name + " · " + i18n.t("connection.stageFailed");
const idle = (name: string) => name + " · " + i18n.t("connection.untested");

it("stops at Client and explains the share limit", async () => {
  vi.mocked(usageApi.requests).mockResolvedValueOnce(page()).mockResolvedValue(page({
    ...failed, failureClass: "blocked", shareBlock: { reason: "share_exhausted", limit: 20 },
  }));
  await diagnostics();
  await start(502);
  expect(route()).toEqual([passed("Router"), broken("Client"), idle(host)]);
  expect(document.body.textContent).toContain(i18n.t("usage.blockReason.share_exhausted"));
  expect(document.body.textContent).toContain(i18n.t("usage.blockAction.share_exhausted"));
  expect(button(i18n.t("usage.openService"))).toBeTruthy();
});

it("marks all stages passed without looking up the successful result", async () => {
  await diagnostics();
  expect(route()).toEqual([idle("Router"), idle("Client"), idle(host)]);
  await start(200, true);
  expect(route()).toEqual([passed("Router"), passed("Client"), passed(host)]);
  expect(usageApi.requests).toHaveBeenCalledOnce();
});

it.each([
  [401, "keyExpired"], [403, "denied"], [429, "limited"], [502, "disconnected"],
  [503, "disconnected"], [504, "disconnected"], [undefined, "disconnected"], [400, "retryLater"],
] as const)("times out with Router advice for an unmatched %s", async (status, advice) => {
  vi.mocked(usageApi.requests).mockResolvedValue(page({ ...failed, startedAtMs: 90, statusCode: status ?? 0 }));
  await diagnostics();
  vi.useFakeTimers();
  await start(status);
  await act(async () => { await vi.advanceTimersByTimeAsync(2100); });
  expect(button(i18n.t("connection.start")).disabled).toBe(false);
  expect(route()).toEqual([broken("Router"), idle("Client"), idle(host)]);
  expect(document.body.textContent).toContain(i18n.t("connection.noRecord"));
  expect(document.body.textContent).toContain(i18n.t("connection." + advice));
  if (status) expect(document.body.textContent).toContain("HTTP " + status);
  expect(auth.send).toHaveBeenCalledOnce();
});

it.each([401, 403, 404, 409, 502, 0])("explains Router action errors on both tabs (%s)", async status => {
  await diagnostics();
  for (const label of ["connection.start", "connection.models"]) {
    if (status) auth.send.mockResolvedValueOnce(Response.json({}, { status }));
    else auth.send.mockRejectedValueOnce(new Error("private"));
    await act(async () => button(i18n.t(label)).click());
    const reason = status === 401 || status === 403 ? "loginRequired" : status === 404 || status === 409 ? "shareChanged" : "disconnected";
    expect(document.body.textContent).toContain(i18n.t("connection." + reason));
    expect(document.body.textContent).not.toContain(i18n.t("connection.noRecord"));
    if (label === "connection.start") expect(route()).toEqual([broken("Router"), idle("Client"), idle(host)]);
  }
  expect(usageApi.requests).toHaveBeenCalledOnce();
});

it.each(["before", "after"])("falls back quietly if history is unavailable %s the test", async when => {
  const requests = vi.mocked(usageApi.requests);
  if (when === "after") requests.mockResolvedValueOnce(page());
  requests.mockRejectedValue(new Error("private"));
  await diagnostics();
  await start(400);
  expect(requests).toHaveBeenCalledTimes(when === "after" ? 2 : 1);
  expect(document.body.textContent).toContain(i18n.t("connection.failed"));
  expect(document.body.textContent).not.toMatch(/tokenswitch_internal|private/);
  expect(document.body.textContent).not.toContain(i18n.t("connection.noRecord"));
});

it.each(["close", "switch", "logout"])("aborts the delayed history lookup on %s", async action => {
  let finish!: (result: ReturnType<typeof page>) => void;
  const requests = vi.mocked(usageApi.requests).mockResolvedValueOnce(page())
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await diagnostics();
  await start(502);
  const signal = requests.mock.calls[1][3]!;
  await act(async () => {
    if (action === "switch") button("Claude Code").click();
    if (action === "close") {
      close.mockImplementationOnce(() => root.render(null));
      button(i18n.t("common.close")).click();
    }
    if (action === "logout") window.dispatchEvent(new Event("tokenswitch-client-auth-expired"));
  });
  expect(signal.aborted).toBe(true);
  await act(async () => finish(page(failed)));
  expect(document.body.textContent).not.toContain(i18n.t("usage.serviceFailure.network"));
  expect(document.body.textContent).not.toContain("HTTP 502");
});

it.each(["before", "after"])("bounds a stalled history query %s the test", async when => {
  const requests = vi.mocked(usageApi.requests);
  if (when === "after") requests.mockResolvedValueOnce(page());
  requests.mockImplementationOnce(() => new Promise(() => {}));
  await diagnostics();
  vi.useFakeTimers();
  await start(502);
  await act(async () => { await vi.advanceTimersByTimeAsync(2100); });
  expect(auth.send).toHaveBeenCalledOnce();
  expect(requests.mock.calls.at(-1)![3]?.aborted).toBe(true);
  expect(button(i18n.t("connection.start")).disabled).toBe(false);
  expect(document.body.textContent).toContain(i18n.t(when === "before" ? "connection.failed" : "connection.noRecord"));
});

function modelBundle(policy: ProviderRuntimePlan["modelPolicy"], testModel?: string) {
  return {
    familyId: "family.custom_http", surfaceTestModels: { codex: testModel },
    surfaces: { codex: { provider: { id: "custom" }, revision: 1,
      runtime: { runtimeFingerprint: "fp", modelPolicy: policy, testModel } } },
  } as unknown as ProviderBundleView;
}

function modelField() {
  return document.querySelector<HTMLInputElement>('input[aria-label="' + i18n.t("connection.model") + '"]')!;
}
async function typeInto(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const options = () => Array.from(document.querySelectorAll<HTMLButtonElement>('button[role="option"]'));
const clickLabel = (name: string) => act(async () => button(name).click());
const openModels = () => clickLabel(i18n.t("connection.chooseModel"));
const catalog = (...ids: string[]) => Response.json({ apps: [
  { app: "codex", state: "ready", models: ids.map(id => ({ id })) },
  { app: "claude", state: "ready", models: [{ id: "claude-only" }] },
] });

it("shares a lazy searchable catalog with the models tab and keeps only per-tool choices until close", async () => {
  await render(false, modelBundle({ mode: "passthrough" }, "probe"));
  expect(modelField()?.value).toBe("probe");
  expect(auth.send).not.toHaveBeenCalled();
  auth.send.mockResolvedValueOnce(catalog(...Array.from({ length: 400 }, (_, i) => "model-" + i)));
  await openModels();
  expect(options()).toHaveLength(401);
  await typeInto(document.querySelector<HTMLInputElement>('[aria-label="' + i18n.t("bundleActions.search") + '"]')!, "MODEL-399");
  expect(options()).toHaveLength(1);
  await act(async () => options()[0].click());
  expect(modelField().value).toBe("model-399");
  expect(document.querySelector("pre")!.textContent).toContain('model = "model-399"');
  await clickLabel(i18n.t("connection.models"));
  const panel = document.querySelector("ul")!.closest<HTMLElement>(".overflow-y-auto")!;
  panel.scrollTop = 4500;
  await clickLabel(i18n.t("connection.useModel") + " model-2");
  expect(panel.scrollTop).toBe(0);
  expect(document.activeElement).toBe(button(i18n.t("connection.setup")));
  expect(modelField().value).toBe("model-2");
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining('model = "model-2"'));
  await clickLabel("Claude Code");
  expect(modelField().placeholder).toBe(i18n.t("connection.toolDefault"));
  await openModels();
  expect(options().map(node => node.textContent)).toEqual([i18n.t("connection.toolDefault"), "claude-only"]);
  await act(async () => options()[1].click());
  expect(document.body.textContent).toContain(i18n.t("connection.claudeAliasesHint"));
  await clickLabel(i18n.t("connection.once"));
  await act(async () => {
    const select = document.querySelector("select")!;
    select.value = "windows";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(document.querySelector("pre")!.textContent).toContain("$env:ANTHROPIC_DEFAULT_HAIKU_MODEL='claude-only'");
  await clickLabel("Codex");
  expect(document.querySelector("pre")!.textContent).toContain("-c 'model=model-2'");
  await openModels();
  await act(async () => options()[0].click());
  expect(document.querySelector("pre")!.textContent).not.toContain("model=");
  await clickLabel("Claude Code");
  expect(modelField().value).toBe("claude-only");
  expect(auth.send).toHaveBeenCalledOnce();
  expect(JSON.stringify([localStorage, sessionStorage, client.getQueriesData({})])).not.toContain("claude-only");
  await act(async () => root.render(null));
  await render(false, modelBundle({ mode: "passthrough" }, "probe"));
  expect(modelField().value).toBe("probe");
});

it.each(["zh", "zh-TW", "en", "ja"])("updates the Claude hint and configuration together in %s", async language => {
  await i18n.changeLanguage(language);
  await render(false, modelBundle({ mode: "passthrough" }));
  await clickLabel("Claude Code");
  const haiku = i18n.getResource(language, "translation", "connection.haikuHint");
  const aliases = i18n.getResource(language, "translation", "connection.claudeAliasesHint");
  expect(aliases).toBeTruthy();
  const settings = () => JSON.parse(document.querySelector("pre")!.textContent!).env;
  await typeInto(modelField(), "relay-model");
  expect(document.body.textContent).toContain(aliases);
  expect(document.body.textContent).not.toContain(haiku);
  expect(settings().ANTHROPIC_DEFAULT_SONNET_MODEL).toBe("relay-model");
  await typeInto(modelField(), "claude-opus-5-6");
  expect(document.body.textContent).toContain(haiku);
  expect(document.body.textContent).not.toContain(aliases);
  expect(settings().ANTHROPIC_DEFAULT_HAIKU_MODEL).toBe("claude-opus-5-6");
  expect(settings().ANTHROPIC_DEFAULT_SONNET_MODEL).toBeUndefined();
  await typeInto(modelField(), "");
  expect(document.body.textContent).not.toContain(haiku);
  expect(document.body.textContent).not.toContain(aliases);
  expect(settings().ANTHROPIC_DEFAULT_HAIKU_MODEL).toBeUndefined();
});

it.each(["allowlist", "denylist"] as const)("enforces %s on the menu, typed models and the shared list", async mode => {
  const models = mode === "allowlist" ? ["first", "second"] : ["blocked"];
  await render(false, modelBundle({ mode: "passthrough", requestFilter: { mode, models } }, "second"));
  expect(modelField()?.value).toBe("second");
  auth.send.mockResolvedValueOnce(catalog("first", "second", "blocked"));
  await clickLabel(i18n.t("connection.models"));
  expect(document.querySelector("ul")!.textContent).not.toContain("blocked");
  await clickLabel(i18n.t("connection.setup"));
  await openModels();
  expect(options().map(node => node.textContent)).toEqual([
    ...(mode === "allowlist" ? [] : [i18n.t("connection.toolDefault")]), "first", "second",
  ]);
  await act(async () => options().at(-2)!.click());
  await typeInto(modelField(), "blocked");
  expect(document.body.textContent).toContain(i18n.t("connection.modelDenied"));
  expect(commandButton(0).disabled).toBe(true);
  expect(document.querySelector("pre")!.textContent).not.toContain("blocked");
  await typeInto(modelField(), "");
  expect(commandButton(0).disabled).toBe(mode === "allowlist");
  await typeInto(modelField(), "first");
  expect(commandButton(0).disabled).toBe(false);
  expect(document.querySelector("pre")!.textContent).toContain('model = "first"');
  expect(auth.send).toHaveBeenCalledOnce();
});

it("explains a fixed model without a picker or model override", async () => {
  await render(false, modelBundle({ mode: "single", upstreamModel: "fixed/v1" }, "ignored"));
  expect(document.body.textContent).toContain(i18n.t("connection.fixedModel", { model: "fixed/v1" }));
  expect(modelField()).toBeNull();
  expect(document.querySelector("pre")!.textContent).not.toContain("model = ");
  expect(auth.send).not.toHaveBeenCalled();
});

it.each(["family.github_copilot", "family.kimi_code", "family.openrouter", "family.custom_http", "family.claude_oauth", "family.anthropic_api_key"])(
  "shows the tool default and the appropriate help for %s", async familyId => {
    await render(false, { ...modelBundle({ mode: "passthrough" }), familyId });
    await clickLabel("Claude Code");
    expect(modelField()?.placeholder).toBe(i18n.t("connection.toolDefault"));
    expect(document.body.textContent!.includes(i18n.t("connection.pickHint"))).toBe(
      !["family.claude_oauth", "family.anthropic_api_key"].includes(familyId));
    await typeInto(modelField(), "new-choice");
    expect(document.querySelector("pre")!.textContent).toContain('"ANTHROPIC_MODEL": "new-choice"');
    expect(auth.send).not.toHaveBeenCalled();
  },
);

it("does not block editing, copying or testing while a catalog stalls, fails or returns empty", async () => {
  await render();
  let finish!: (response: Response) => void;
  auth.send.mockImplementationOnce(() => new Promise<Response>(resolve => { finish = resolve; }));
  await openModels();
  expect(document.body.textContent).toContain(i18n.t("connection.loadingModels"));
  expect(document.body.textContent).not.toContain(i18n.t("common.retry"));
  await act(async () => { document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(close).not.toHaveBeenCalled();
  expect(options()).toHaveLength(0);
  expect(document.body.textContent).not.toContain(i18n.t("common.retry"));
  await clickLabel(i18n.t("connection.models"));
  await clickLabel(i18n.t("connection.setup"));
  await typeInto(modelField(), "hand/typed:v1");
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining('model = "hand/typed:v1"'));
  expect(auth.send).toHaveBeenCalledOnce();
  await act(async () => finish(Response.json({}, { status: 503 })));
  expect(document.body.textContent).toContain(i18n.t("providerEdit.modelLoadFailed"));
  await clickLabel(i18n.t("connection.once"));
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "fixture" }));
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining("-c 'model=hand/typed:v1'"));
  auth.send.mockResolvedValueOnce(catalog());
  await clickLabel(i18n.t("common.retry"));
  expect(document.body.textContent).toContain(i18n.t("connection.emptyModels"));
  auth.send.mockResolvedValueOnce(catalog("recovered"));
  await clickLabel(i18n.t("common.retry"));
  expect(modelField().value).toBe("hand/typed:v1");
  await openModels();
  expect(options().at(-1)?.textContent).toBe("recovered");
  await act(async () => { document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  auth.send.mockResolvedValueOnce(Response.json({ success: true, status: 200 }));
  await clickLabel(i18n.t("connection.test"));
  expect(JSON.parse(auth.send.mock.lastCall![1].body)).toEqual({
    action: "test", app: "codex", shareId: info.shareId, subdomain: host,
  });
  await act(async () => { document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(close).toHaveBeenCalledOnce();
});

it("loads saved request IDs on demand for local owners without a Router session", async () => {
  auth.remote = false;
  const { providersApi } = await import("@/lib/api/providers");
  const fetch = vi.spyOn(providersApi, "fetchSavedModels").mockImplementation(async scope => ({
    scope, source: "upstream", stale: false, fetchedAtMs: 0, models: [{ id: "request-id", upstreamModel: "wire" }],
  }));
  await render(false, modelBundle({ mode: "passthrough" }));
  expect(fetch).not.toHaveBeenCalled();
  await openModels();
  await act(async () => options()[1].click());
  await act(async () => commandButton(0).click());
  expect(copy).toHaveBeenLastCalledWith(expect.stringContaining('model = "request-id"'));
  expect(auth.send).not.toHaveBeenCalled();
});

it("navigates model options from search and cancels a refresh on close", async () => {
  await render();
  auth.send.mockResolvedValueOnce(catalog("first", "last"));
  await openModels();
  const search = document.querySelector<HTMLInputElement>('[aria-label="' + i18n.t("bundleActions.search") + '"]')!;
  await act(async () => {
    search.focus();
    search.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
  });
  expect(document.activeElement).toBe(options().at(-1));
  await act(async () => (document.activeElement as HTMLButtonElement).click());
  expect(modelField().value).toBe("last");
  await clickLabel(i18n.t("connection.models"));
  auth.send.mockImplementationOnce(() => new Promise(() => {}));
  await clickLabel(i18n.t("connection.refresh"));
  expect(JSON.parse(auth.send.mock.lastCall![1].body).action).toBe("refresh");
  const signal = auth.send.mock.lastCall![1].signal;
  await act(async () => root.render(null));
  expect(signal.aborted).toBe(true);
});

it("copies the official Gemini override with a key and restores the tool default", async () => {
  vi.mocked(shareApi.getConnectInfo).mockResolvedValue({
    ...info, snippets: [{ app: "gemini", title: "Gemini", env: { GOOGLE_GEMINI_BASE_URL: base } }],
  });
  await render(false, { ...modelBundle({ mode: "passthrough" }), familyId: "family.gemini_api_key" });
  expect(modelField()?.placeholder).toBe(i18n.t("connection.toolDefault"));
  expect(document.body.textContent).not.toContain(i18n.t("connection.pickHint"));
  await typeInto(modelField(), "gemini/fast:v1");
  auth.send.mockResolvedValueOnce(Response.json({ apiToken: "example" }));
  await act(async () => commandButton(1).click());
  expect(parseEnv(copy.mock.lastCall![0]).GEMINI_MODEL).toBe("gemini/fast:v1");
  await clickLabel(i18n.t("connection.once"));
  expect(document.querySelector("pre")!.textContent).toContain("gemini -m 'gemini/fast:v1'");
  await typeInto(modelField(), "");
  expect(document.querySelector("pre")!.textContent).not.toContain(" -m ");
});

it("uses the allowlist even without discovery and never offers the tool default", async () => {
  const requestFilter = { mode: "allowlist" as const, models: ["first", "second"] };
  await render(false, modelBundle({ mode: "passthrough", requestFilter }, "missing"));
  expect(modelField()?.value).toBe("first");
  await openModels();
  expect(options().map(node => node.textContent)).toEqual(requestFilter.models);
  expect(auth.send).not.toHaveBeenCalled();
});

it("aligns the setup menu to the end of the full field and caps it at the viewport", async () => {
  await render();
  // jsdom's zero-width viewport would force Radix to flip the alignment.
  vi.spyOn(document.documentElement, "clientWidth", "get").mockReturnValue(390);
  vi.spyOn(document.documentElement, "clientHeight", "get").mockReturnValue(844);
  const row = modelField().parentElement!;
  vi.spyOn(row, "getBoundingClientRect").mockReturnValue(new DOMRect(30, 80, 330, 32));
  auth.send.mockResolvedValueOnce(catalog("example"));
  await openModels();
  const menu = document.querySelector<HTMLElement>('[role="listbox"]')!.closest<HTMLElement>('[data-align]')!;
  expect(menu.getAttribute("data-align")).toBe("end");
  expect(menu.parentElement!.style.getPropertyValue("--radix-popper-anchor-width")).toBe("330px");
  expect(menu.classList.contains("w-[var(--radix-popover-trigger-width)]")).toBe(true);
  expect(menu.classList.contains("max-w-[90vw]")).toBe(true);
});

it.each([["zh", "pending"], ["zh-TW", "ready"], ["en", "pending"], ["ja", "ready"]])(
  "distinguishes an empty catalog from an unsuccessful search in %s (%s)", async (language, state) => {
    await i18n.changeLanguage(language);
    await render();
    auth.send.mockResolvedValueOnce(Response.json({ apps: [{ app: "codex", state, models: [] }] }));
    await openModels();
    const empty = i18n.getResource(language, "translation", "connection.emptyModels");
    expect(empty).toBeTruthy();
    expect(document.body.textContent).toContain(empty);
    expect(document.body.textContent).not.toContain(i18n.t("providerEdit.emptyModels"));
    expect(button(i18n.t("common.retry")).disabled).toBe(false);
    const search = document.querySelector<HTMLInputElement>('[aria-label="' + i18n.t("bundleActions.search") + '"]')!;
    await typeInto(search, "no-such-model");
    expect(document.body.textContent).toContain(i18n.t("bundleActions.noMatch"));
    expect(document.body.textContent).not.toContain(empty);
    await typeInto(search, "");
    expect(document.body.textContent).toContain(empty);
    expect(auth.send).toHaveBeenCalledOnce();
  },
);

it("shows a stale warning only on the models tab and keeps the cached option usable", async () => {
  await render();
  auth.send.mockResolvedValueOnce(Response.json({
    apps: [{ app: "codex", state: "stale", models: [{ id: "cached" }] }],
  }));
  await openModels();
  expect(document.body.textContent).not.toContain(i18n.t("connection.stale"));
  await act(async () => options()[1].click());
  expect(modelField().value).toBe("cached");
  expect(document.body.textContent).not.toContain(i18n.t("connection.stale"));
  await clickLabel(i18n.t("connection.models"));
  expect(document.body.textContent).toContain(i18n.t("connection.stale"));
  expect(auth.send).toHaveBeenCalledOnce();
});

it("keeps a replacement catalog request pending when its cancelled predecessor settles", async () => {
  let selection!: ReturnType<typeof useConnectionModels>;
  function Harness() {
    selection = useConnectionModels(info, "codex", true);
    return null;
  }
  await act(async () => root.render(<Harness />));
  let finishOld!: (response: Response) => void;
  let finishNew!: (response: Response) => void;
  auth.send.mockImplementationOnce(() => new Promise(resolve => { finishOld = resolve; }))
    .mockImplementationOnce(() => new Promise(resolve => { finishNew = resolve; }));
  await act(async () => {
    void selection.load();
    selection.cancel();
    void selection.load(true);
  });
  await act(async () => finishOld(catalog("old")));
  await act(async () => { void selection.load(true); });
  expect(auth.send).toHaveBeenCalledTimes(2);
  await act(async () => finishNew(catalog("new")));
  expect(selection.catalog?.models).toEqual([{ id: "new" }]);
});

const serverNow = new Date(2026, 8, 15, 14, 30).getTime();
const caller = "me@example.test";
const toolRequest: UsageRequest = {
  ...failed, recordKind: "user_inference", userEmail: caller, clientFamily: "claude-code",
  clientVersion: "2.1.0", requestedModel: "relay-model", startedAtMs: serverNow + 1000,
  statusCode: 200, outcome: "success", failureClass: null, serviceFailureReason: null,
};

function historyPage(...rows: UsageRequest[]) {
  return { data: rows, meta: { generatedAtMs: serverNow, fromMs: serverNow - 86400000, toMs: serverNow + 1, total: rows.length } };
}

async function setupWatch({ email = caller, tenant = false, zen = false } = {}) {
  vi.useFakeTimers();
  client.setDefaultOptions({ queries: { staleTime: Infinity, retry: false } });
  client.setQueryData([...shareKeys.connectInfo(share.id), share.configRevision], {
    ...info, snippets: [...info.snippets, { app: "gemini", title: "Gemini", env: {} }],
  });
  client.setQueryData(providerBundleKeys.all, [{ id: "b", familyId: "family.custom_http", surfaces: {} }]);
  client.setQueryData(shareKeys.list(), [{ ...share, bindings: { codex: "b" } }]);
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <WorkspaceScope.Provider value={{ role: tenant ? "tenant" : "owner", ownerEmail: email, commands: null }}>
        <ShareConnectionDialog share={share} close={() => root.render(null)}
          bundle={zen ? { familyId: "family.opencode_zen", surfaces: {} } as ProviderBundleView : undefined} />
      </WorkspaceScope.Provider>
    </QueryClientProvider>,
  ));
}

const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const watchText = () => document.querySelector('[role="status"]')?.textContent;
const waiting = "No requests from Codex yet";

it("watches only new user inference on this share and interface, then stops on success from another tool", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch({ email: " ME@Example.test " });
  expect(watchText()).toContain(waiting);
  const focus = document.activeElement;
  requests.mockResolvedValue(historyPage(
    { ...toolRequest, userEmail: "another@example.test" }, { ...toolRequest, userEmail: null },
    { ...toolRequest, app: "claude" }, { ...toolRequest, shareId: "other" },
    { ...toolRequest, startedAtMs: serverNow - 1 }, { ...toolRequest, outcome: "pending" },
    { ...toolRequest, recordKind: "health_probe" }, { ...toolRequest, recordKind: "internal_supplemental" },
  ));
  await tick(3000);
  expect(requests.mock.calls.at(-1)?.[0]).toMatchObject({ app: "codex", shareId: share.id, userEmail: caller, fromMs: serverNow });
  expect(watchText()).toContain(waiting);
  requests.mockResolvedValue(historyPage(toolRequest));
  await tick(3000);
  expect(watchText()).toContain("Connected · Just now · Claude Code 2.1.0 · relay-model");
  expect(document.activeElement).toBe(focus);
  const count = requests.mock.calls.length;
  await tick(30000);
  expect(requests).toHaveBeenCalledTimes(count);
});

it("shows only this person's last seven days of success and continues through a failed request to success", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  const previous = { ...toolRequest, startedAtMs: serverNow - 600000 };
  requests.mockImplementation(async q => q.outcome === "success" ? historyPage(
    { ...previous, userEmail: "someone@example.test", clientFamily: "codex" }, previous,
  ) : historyPage());
  await setupWatch();
  expect(watchText()).toContain("Last success: Today 14:20 · Claude Code");
  expect(watchText()).toContain(waiting);
  requests.mockResolvedValue(historyPage({ ...toolRequest, ...failed, startedAtMs: serverNow + 1 }));
  await tick(3000);
  expect(watchText()).toContain("Claude Code 2.1.0");
  expect(watchText()).toContain(i18n.t("usage.serviceFailure.network"));
  expect(watchText()).toContain(i18n.t("health.advice.address"));
  expect(button(i18n.t("usage.openService"))).toBeTruthy();
  expect(button("View this request")).toBeTruthy();
  requests.mockResolvedValue(historyPage(toolRequest));
  await tick(3000);
  expect(watchText()).toContain("Connected");
  expect(watchText()).not.toContain(i18n.t("usage.serviceFailure.network"));
});

it("looks beyond the default day without treating a week-old success as new", async () => {
  const week = 7 * 86400000;
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  requests.mockImplementation(async q => q.fromMs === serverNow - week
    ? historyPage({ ...toolRequest, startedAtMs: serverNow - week - 1 }) : historyPage());
  await setupWatch();
  expect(requests.mock.calls.some(([q]) => q.fromMs === serverNow - week && q.outcome === "success")).toBe(true);
  expect(watchText()).not.toContain("Last success");
  expect(watchText()).toContain(waiting);
});

it("never claims a personal connection or invents a tool name without an identity", async () => {
  auth.remote = false;
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch({ email: "" });
  requests.mockResolvedValue(historyPage({ ...toolRequest, clientFamily: "other" }));
  await tick(3000);
  expect(requests.mock.calls.at(-1)?.[0].userEmail).toBeUndefined();
  expect(watchText()).toContain("Received a request · Success · Just now · relay-model");
  expect(watchText()).not.toContain("Connected");
});

it.each([true, false])("excludes the dialog's own test after switching back to setup (success=%s)", async success => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  const status = success ? 200 : 502;
  const test: UsageRequest = { ...toolRequest, clientFamily: "other", startedAtMs: serverNow + 10,
    statusCode: status, outcome: success ? "success" : "upstream_error" };
  auth.send.mockResolvedValueOnce(Response.json({ success, status, durationMs: 90 }));
  requests.mockResolvedValueOnce(historyPage()).mockResolvedValue(historyPage(test));
  await clickLabel(i18n.t("connection.test"));
  await clickLabel(i18n.t("connection.setup"));
  await tick(3000);
  expect(watchText()).toContain(waiting);
  requests.mockResolvedValue(historyPage(test, { ...toolRequest, startedAtMs: serverNow + 12 }));
  await tick(3000);
  expect(watchText()).toContain("Connected");
});

it("uses exactly the generated setup paths and step count in all twelve troubleshooting variants", async () => {
  vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  for (const [app, title] of [["codex", "Codex"], ["claude", "Claude Code"], ["gemini", "Gemini CLI"]] as const) {
    await clickLabel(title);
    await tick(119999);
    expect(watchText()).not.toContain("Copy the entire key");
    await tick(1);
    for (const once of [false, true]) {
      await clickLabel(i18n.t(once ? "connection.once" : "connection.saved"));
      for (const windows of [false, true]) {
        const os = document.querySelector("select")!;
        await act(async () => {
          os.value = windows ? "windows" : "unix";
          os.dispatchEvent(new Event("change", { bubbles: true }));
        });
        const { steps } = configuration(info, { app, title, env: {} }, { once, windows });
        expect(document.body.textContent).toContain((steps.length + 1) + ". Send a message in the tool");
        const tips = Array.from(document.querySelectorAll('[role="status"] li'), item => item.textContent);
        expect(tips).toHaveLength(3);
        expect(tips[0]).toContain(title);
        expect(tips[1]).toBe(once ? "Run the tool in the same terminal where you pasted the commands."
          : "Check that you edited " + steps.flatMap(step => step.path ?? []).join(" and ") + ".");
        expect(tips[2]).toContain("Copy the entire key");
      }
    }
  }
});

it.each(["tool", "tab", "close"])("cancels an in-flight setup lookup on %s and ignores late results", async action => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  let finish!: (page: ReturnType<typeof historyPage>) => void;
  requests.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await tick(3000);
  const signal = requests.mock.calls.at(-1)?.[3];
  await clickLabel(action === "tool" ? "Claude Code" : i18n.t(action === "tab" ? "bundleActions.diagnostics" : "common.close"));
  expect(signal?.aborted).toBe(true);
  await act(async () => finish(historyPage(toolRequest)));
  expect(document.body.textContent).not.toContain("relay-model");
  if (action === "tool") expect(watchText()).toContain("No requests from Claude Code yet");
});

it("catches up immediately if the tab was hidden before the watch established its baseline", async () => {
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  const requests = vi.mocked(usageApi.requests).mockImplementation(async query =>
    query.outcome === "success" ? historyPage() : historyPage(toolRequest));
  await setupWatch();
  await tick(10000);
  expect(requests).not.toHaveBeenCalled();
  visibility.mockReturnValue("visible");
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  await tick(1000);
  expect(watchText()).toContain("Connected");
});

it("checks the terminal result on window return even if the tab stayed visible", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  await tick(300000);
  requests.mockClear();
  window.dispatchEvent(new Event("blur"));
  await tick(3000);
  requests.mockResolvedValue(historyPage(toolRequest));
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  await tick(1000);
  expect(requests).toHaveBeenCalledOnce();
  expect(watchText()).toContain("Connected");
});

it("pauses while hidden, slows down after five minutes and lets the owner resume after fifteen", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  await setupWatch();
  requests.mockClear();
  await tick(3000);
  expect(requests).toHaveBeenCalledOnce();
  visibility.mockReturnValue("hidden");
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  await tick(297000);
  expect(requests).toHaveBeenCalledOnce();
  visibility.mockReturnValue("visible");
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  requests.mockClear();
  await tick(14999);
  expect(requests).not.toHaveBeenCalled();
  await tick(1);
  expect(requests).toHaveBeenCalledOnce();
  await tick(585000);
  const count = requests.mock.calls.length;
  await tick(30000);
  expect(requests).toHaveBeenCalledTimes(count);
  await clickLabel("Keep waiting");
  await tick(3000);
  expect(requests.mock.calls.length).toBeGreaterThan(count);
});

it("silently retries history, explains three consecutive failures and recovers", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  requests.mockRejectedValue(new Error("private detail"));
  await tick(6000);
  expect(watchText()).toContain(waiting);
  await tick(3000);
  expect(watchText()).toContain("Request history is temporarily unavailable");
  expect(document.body.textContent).not.toContain("private detail");
  requests.mockResolvedValue(historyPage());
  await tick(3000);
  expect(watchText()).toContain(waiting);
});

it.each(["tenant", "zen", "forbidden"])("omits the entire setup check for %s", async mode => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  if (mode === "forbidden") requests.mockRejectedValue(Object.assign(new Error(), { status: 403 }));
  await setupWatch({ tenant: mode === "tenant", zen: mode === "zen" });
  await tick(9000);
  expect(requests).toHaveBeenCalledTimes(mode === "forbidden" ? 1 : 0);
  expect(document.body.textContent).not.toContain("Send a message in the tool");
});

it("explains a hosted tool rejection and old requests without operation names", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  const failure = { ...toolRequest, ...failed, startedAtMs: serverNow + 1, statusCode: 403, failureClass: "blocked" as const,
    serviceFailureReason: null, failureKind: "SHARE_CAPABILITY_DISABLED" };
  requests.mockResolvedValue(historyPage(failure));
  await tick(3000);
  expect(watchText()).toContain("Built-in tools");
  requests.mockResolvedValue(historyPage({ ...failure, shareBlock: { reason: "capability_disabled", operations: ["tool.web_search"] } }));
  await tick(3000);
  expect(watchText()).toContain("Web search");
  expect(watchText()).toContain('web_search = "disabled"');
});

it("keeps the failure details open until dismissed even when a new success arrives", async () => {
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  const failure = { ...toolRequest, ...failed, startedAtMs: serverNow + 1 };
  requests.mockResolvedValue(historyPage(failure));
  vi.spyOn(usageApi, "request").mockResolvedValue({ data: failure, meta: historyPage().meta });
  await tick(3000);
  await clickLabel("View this request");
  expect(usageApi.request).toHaveBeenCalledWith(failure.requestId);
  requests.mockResolvedValue(historyPage(toolRequest));
  await tick(3000);
  const dialogs = document.querySelectorAll('[role="dialog"]');
  expect(dialogs).toHaveLength(2);
  await act(async () => dialogs[1].querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click());
  await tick(3000);
  expect(watchText()).toContain("Connected");
});

it("counts from opening even when the setup instructions take time to load", async () => {
  vi.useFakeTimers();
  let resolve!: (value: ConnectInfo) => void;
  vi.mocked(shareApi.getConnectInfo).mockImplementationOnce(() => new Promise(r => { resolve = r; }));
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <ShareConnectionDialog share={share} close={close} />
    </QueryClientProvider>,
  ));
  await tick(5000);
  await act(async () => resolve(info));
  await tick(10);
  requests.mockResolvedValue(historyPage({ ...toolRequest, startedAtMs: serverNow - 2000 }));
  await tick(3000);
  expect(watchText()).toContain("Received a request");
});

it("keeps checking live traffic when the optional older history is unavailable", async () => {
  vi.mocked(usageApi.requests).mockImplementation(async q => {
    if (q.toMs) throw new Error("older requests unavailable");
    return q.fromMs === serverNow ? historyPage(toolRequest) : historyPage();
  });
  await setupWatch();
  await tick(3000);
  expect(watchText()).toContain("Connected");
});

function observeSetupStep() {
  let notify!: IntersectionObserverCallback;
  let target!: HTMLElement;
  let panel: Element | Document | null | undefined;
  const disconnect = vi.fn();
  vi.stubGlobal("IntersectionObserver", class {
    constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      notify = callback;
      panel = options?.root;
    }
    observe(element: HTMLElement) { target = element; }
    disconnect = disconnect;
  });
  return {
    get step() { return target; },
    get panel() { return panel; },
    disconnect,
    visible: (isIntersecting: boolean) => act(async () => {
      notify([{ target, isIntersecting } as IntersectionObserverEntry], {} as IntersectionObserver);
    }),
  };
}

it("offers one fixed shortcut only while the setup result is outside the scrolling panel", async () => {
  const observer = observeSetupStep();
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch();
  expect(observer.step?.textContent).toContain(waiting);
  expect(observer.panel).toBe(observer.step.closest(".overflow-y-auto"));
  const label = "Waiting for the first request from Codex";
  await observer.visible(true);
  expect(document.body.textContent).not.toContain(label);
  await observer.visible(false);
  const link = button(label);
  expect(observer.panel!.contains(link)).toBe(false);
  expect(link.querySelector(".truncate")).toBeTruthy();
  expect(document.querySelectorAll('[role="status"]')).toHaveLength(1);
  observer.step.scrollIntoView = vi.fn();
  await act(async () => link.click());
  expect(observer.step.scrollIntoView).toHaveBeenCalledOnce();
  await observer.visible(true);
  expect(link.isConnected).toBe(false);
  await observer.visible(false);
  requests.mockRejectedValue(new Error("offline"));
  await tick(9000);
  expect(button(i18n.t("connection.historyUnavailable"))).toBeTruthy();
  requests.mockResolvedValue(historyPage({ ...toolRequest, ...failed, startedAtMs: serverNow + 1 }));
  await tick(3000);
  expect(button("Received a failed request")).toBeTruthy();
  requests.mockResolvedValue(historyPage(toolRequest));
  await tick(3000);
  const connected = button("Connected · Claude Code 2.1.0");
  expect(connected.className).toContain("emerald");
  expect(document.querySelectorAll('[role="status"]')).toHaveLength(1);
  await clickLabel(i18n.t("bundleActions.diagnostics"));
  expect(connected.isConnected).toBe(false);
  expect(observer.disconnect).toHaveBeenCalled();
});

it("avoids a personal claim in the shortcut without an email", async () => {
  const observer = observeSetupStep();
  const requests = vi.mocked(usageApi.requests).mockResolvedValue(historyPage());
  await setupWatch({ email: "" });
  expect(observer.step).toBeTruthy();
  await observer.visible(false);
  requests.mockResolvedValue(historyPage({ ...toolRequest, clientFamily: "other" }));
  await tick(3000);
  expect(button("Received a request · Success")).toBeTruthy();
  expect(document.body.textContent).not.toContain("Connected");
});

it.each(["tenant", "zen", "forbidden"])("does not observe or offer a setup shortcut for %s", async mode => {
  const observer = observeSetupStep();
  if (mode === "forbidden") vi.mocked(usageApi.requests).mockRejectedValue({ status: 403 });
  await setupWatch({ tenant: mode === "tenant", zen: mode === "zen" });
  expect(observer.step).toBeUndefined();
  expect(document.body.textContent).not.toContain("Waiting for the first request");
});

it.each(["ready", "off", "mixed", "offline", "error", "conflict", "pending", "reconfirm", "tenant"] as const)(
  "uses the current grant and surface for search (%s)", async mode => {
    auth.remote = false;
    const email = share.ownerEmail;
    const owner = { email, role: "owner", active: true, revision: 3,
      policy: { tokenLimit: 500, allowedOperations: ["image.edit" as const] } };
    const selected = !["ready", "conflict", "pending"].includes(mode);
    const approved = { ...owner, policy: { ...owner.policy, allowedOperations: ["image.edit" as const, "tool.web_search" as const] } };
    const current = { ...share, configRevision: 5, grantCapabilityPolicy: true, tokenLimit: 1000, parallelLimit: 2,
      userGrants: { [email]: selected ? approved : owner,
        "friend@example.com": { ...approved, role: "shareto", email: "friend@example.com" } } } as ShareRecord;
    const preview = vi.spyOn(shareApi, "previewGrantCapabilities").mockImplementation(async (_id, input) => {
      if (mode === "error") throw Error("offline");
      return { displayVersion: 3, shareId: share.id, configRevision: 5, ready: mode !== "offline", unavailable: false,
        rows: [{ operation: "tool.web_search", available: true, availableApps: mode === "mixed" ? ["claude"] : ["codex"],
          selected, needsReconfirm: mode === "reconfirm" }],
        ...(!input.subject && { previewCredential: "review", expiresAt: Date.now() + 50000,
          requiredAcknowledgements: [{ scope: email, condition: "gap", operation: "tool.web_search" as const }] }) };
    });
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    vi.spyOn(shareApi, "preflightProviderBundleShare").mockResolvedValue({ canShare: true } as never);
    const save = vi.spyOn(shareApi, "saveProviderBundleShare").mockResolvedValue({
      ...current, configRevision: 6, routerSync: { status: mode === "pending" ? "pending" : "synced" },
      userGrants: { ...current.userGrants, [email]: mode === "off" ? owner : approved },
    });
    if (mode === "conflict") save.mockRejectedValue({ status: 409 });
    await act(async () => root.render(<QueryClientProvider client={client}>
      <WorkspaceScope.Provider value={{ role: mode === "tenant" ? "tenant" : "owner", commands: null, ownerEmail: email, tenantEmail: email }}>
        <ShareConnectionDialog share={current} close={close} bundle={{ ...modelBundle({ mode: "passthrough" }), id: "bundle" }} />
      </WorkspaceScope.Provider>
    </QueryClientProvider>));
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)); });
    const toggle = () => document.querySelector<HTMLButtonElement>('button[role=switch]');
    const disabled = () => document.body.textContent!.includes('web_search = "disabled"');
    expect(preview).toHaveBeenCalled();
    expect(disabled()).toBe(mode !== "tenant" && mode !== "off");
    if (mode === "off") {
      await clickLabel(i18n.t("connection.once"));
      expect(document.querySelector("pre")!.textContent).not.toContain("web_search=disabled");
      await act(async () => toggle()!.click());
      expect(document.querySelector("pre")!.textContent).toContain("web_search=disabled");
      expect(save.mock.calls[0][0].grantCapabilityEdits).toEqual({ [email]: { operations: ["image.edit"], expectedRevision: 3 } });
      expect(document.body.textContent).toContain(i18n.t("connection.searchAdd"));
      return;
    }
    if (mode === "mixed" || mode === "tenant") {
      expect(toggle()).toBeNull();
      if (mode === "mixed") {
        await clickLabel("Claude Code");
        expect(toggle()?.getAttribute("aria-checked")).toBe("true");
      }
      return;
    }
    if (mode === "offline" || mode === "error") {
      expect(toggle()?.getAttribute("aria-checked")).not.toBe("true");
      return;
    }
    expect(toggle()?.getAttribute("aria-checked")).toBe("false");
    await act(async () => toggle()!.click());
    expect(confirm).toHaveBeenCalledOnce();
    const sent = save.mock.calls[0][0];
    expect(sent.grantCapabilityEdits).toEqual({ [email]: { operations: ["image.edit", "tool.web_search"], expectedRevision: 3,
      ...(mode === "reconfirm" && { reconfirm: ["tool.web_search"] }) } });
    expect(Object.keys(sent.userGrantEdits ?? {})).toEqual([]);
    expect(Object.keys(sent.userUsageEdits ?? {})).toEqual([]);
    expect(sent).toMatchObject({ tokenLimit: 1000, parallelLimit: 2, capabilityConsent: { acceptUncovered: ["gap"] } });
    const failed = mode === "conflict" || mode === "pending";
    expect(disabled()).toBe(failed);
    expect(toggle()?.getAttribute("aria-checked") === "true").toBe(!failed);
    if (failed) {
      expect(toggle()?.getAttribute("aria-checked")).toBe("false");
      expect(document.querySelector('[role=alert]')).toBeTruthy();
      expect(document.body.textContent).toContain(i18n.t(mode === "pending" ? "connection.wait" : "connection.searchConflict"));
    }
    else expect(document.body.textContent).toContain(i18n.t("connection.searchRemove"));
  });

function searchSession() {
  vi.useFakeTimers();
  const bundle = { ...modelBundle({ mode: "passthrough" }, "original"), id: "bundle" };
  const email = share.ownerEmail;
  function snapshot(configRevision: number, enabled: boolean) {
    return { ...share, grantCapabilityPolicy: true, configRevision, tokenLimit: -1, parallelLimit: 2,
      userGrants: { [email]: { email, role: "owner", active: true, revision: configRevision,
        policy: { allowedOperations: enabled ? ["tool.web_search"] : [] } } } } as ShareRecord;
  }
  client.setDefaultOptions({ queries: { staleTime: Infinity, retry: false } });
  client.setQueryData([...shareKeys.connectInfo(share.id), 5], {
    ...info, snippets: [...info.snippets, { app: "gemini", title: "Gemini", env: {} }],
  });
  vi.spyOn(shareApi, "previewGrantCapabilities").mockImplementation(async (shareId, input) => ({
    displayVersion: 3, shareId, configRevision: input.expectedConfigRevision, ready: true, unavailable: false,
    rows: [{ operation: "tool.web_search", available: true, availableApps: ["codex", "claude", "gemini"],
      selected: false, needsReconfirm: false }],
    previewCredential: "review", expiresAt: Date.now() + 50000,
  }));
  vi.spyOn(shareApi, "preflightProviderBundleShare").mockResolvedValue({ canShare: true } as never);
  vi.spyOn(shareApi, "saveProviderBundleShare").mockImplementation(async params =>
    snapshot(params.expectedConfigRevision! + 1, !!params.grantCapabilityEdits?.[email].operations.length));
  return async (revision: number, { ownerEmail = email, service = bundle, editable = true } = {}) => {
    await act(async () => root.render(<QueryClientProvider client={client}>
      <WorkspaceScope.Provider value={{ role: "owner", ownerEmail, commands: editable ? null : new Set(["preview_share_capabilities"]) }}>
        <ShareConnectionDialog share={snapshot(revision, revision === 6)} close={close} bundle={service} />
      </WorkspaceScope.Provider>
    </QueryClientProvider>));
    await tick(1);
  };
}

it("keeps the local model, key, command and watch through both search saves only", async () => {
  auth.remote = false;
  const show = searchSession();
  await show(5);
  await typeInto(modelField(), "chosen-model");
  await fill("example-local");
  await clickLabel(i18n.t("connection.once"));
  const system = document.querySelector("select")!;
  await act(async () => {
    system.value = "windows";
    system.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const requests = vi.mocked(usageApi.requests);
  requests.mockResolvedValue(page({ ...toolRequest, app: "codex", userEmail: share.ownerEmail, startedAtMs: 105 }));
  await tick(3000);
  expect(document.body.textContent).toContain("Connected");
  const panel = password().closest<HTMLElement>(".overflow-y-auto")!;
  panel.scrollTop = 317;
  const calls = requests.mock.calls.length;
  await act(async () => commandButton(0).click());
  const before = copy.mock.lastCall![0] as string;
  expect(before.includes("model=chosen-model") && before.includes("example-local") && before.includes("web_search=disabled")).toBe(true);
  for (const revision of [6, 7]) {
    await act(async () => document.querySelector<HTMLButtonElement>("#connection-search")!.click());
    await show(revision);
    expect.soft(modelField()?.value).toBe("chosen-model");
    expect.soft(password()?.value === "example-local").toBe(true);
    expect.soft(document.querySelector("select")?.value).toBe("windows");
    expect.soft(button(i18n.t("connection.once")).getAttribute("aria-pressed")).toBe("true");
    expect.soft(password()?.closest(".overflow-y-auto")?.scrollTop).toBe(317);
    expect.soft(document.body.textContent).toContain("Connected");
    expect.soft(requests.mock.calls.length).toBe(calls);
    await act(async () => commandButton(0).click());
    expect.soft(copy.mock.lastCall![0] === (revision === 6 ? before.replace(" -c 'web_search=disabled'", "") : before)).toBe(true);
  }
  await show(8);
  expect(modelField().value).toBe("original");
  expect(password().value).toBe("");
  await fill("local");
  await show(8, { ownerEmail: "new@example.com" });
  expect(password().value).toBe("");
  await fill("local");
  await show(8, { ownerEmail: "new@example.com", service: { ...modelBundle({ mode: "passthrough" }), id: "another" } });
  expect(password().value).toBe("");
});

it("keeps the models tab and its filter when the search save refreshes the share", async () => {
  const show = searchSession();
  await show(5);
  auth.send.mockResolvedValueOnce(catalog("one", "two"));
  await clickLabel(i18n.t("connection.models"));
  const filter = () => document.querySelector<HTMLInputElement>('input[aria-label="' + i18n.t("bundleActions.search") + '"]');
  await typeInto(filter()!, "two");
  await clickLabel(i18n.t("connection.setup"));
  await act(async () => document.querySelector<HTMLButtonElement>("#connection-search")!.click());
  await clickLabel(i18n.t("connection.models"));
  await show(6);
  expect(button(i18n.t("connection.models")).getAttribute("aria-selected")).toBe("true");
  expect(filter()?.value).toBe("two");
  expect(auth.send).toHaveBeenCalledOnce();
});

it.each(["codex", "claude", "gemini"] as const)("gives visible and read-only web search advice for %s", async app => {
  const show = searchSession();
  const name = { codex: "Codex", claude: "Claude Code", gemini: "Gemini CLI" }[app];
  await show(5);
  if (app !== "codex") await clickLabel(name);
  const failure = { ...toolRequest, ...failed, app, userEmail: share.ownerEmail, statusCode: 403,
    failureClass: "blocked" as const, serviceFailureReason: null, failureKind: "SHARE_CAPABILITY_DISABLED",
    shareBlock: { reason: "capability_disabled" as const, operations: ["tool.web_search" as const] } };
  vi.mocked(usageApi.requests).mockResolvedValue(page(failure));
  await tick(3000);
  expect(document.body.textContent).toContain(i18n.t("connection.searchOff", { tool: name }));
  expect.soft(document.body.textContent).toContain("Turn on Web search above");
  const advice = () => Array.from(document.querySelectorAll('[role="status"]')).find(el => el.textContent?.includes("rejected"))?.textContent;
  expect(advice()?.includes('web_search = "disabled"')).toBe(app === "codex");
  await show(5, { editable: false });
  expect(document.querySelector("#connection-search")).toBeNull();
  expect(advice()).not.toContain("Turn on");
  expect(advice()).toContain(app === "codex" ? 'web_search = "disabled"' : "Ask the person who shared");
});
