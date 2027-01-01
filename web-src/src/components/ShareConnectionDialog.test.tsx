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
import type { ProviderBundleView } from "@/lib/api/providers";
import { ShareConnectionDialog } from "./ShareConnectionDialog";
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
async function fill(value: string) {
  await act(async () => {
    const input = password();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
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
