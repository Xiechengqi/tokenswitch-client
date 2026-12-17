import { afterEach, beforeEach, expect, it, vi } from "vitest";

const origin = "https://router.example.test";
let parent: { postMessage: ReturnType<typeof vi.fn> };

beforeEach(() => {
  vi.resetModules();
  window.history.replaceState(null, "", `/?embed=1&routerOrigin=${encodeURIComponent(origin)}`);
  parent = { postMessage: vi.fn() };
  vi.stubGlobal("parent", parent);
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ token: "client-window-only", expiresAt: new Date(Date.now() + 600_000).toISOString() })));
});

afterEach(() => {
  vi.unstubAllGlobals();
  localStorage.clear();
  document.querySelectorAll('meta[name^="cc-lease-"]').forEach((node) => node.remove());
  window.history.replaceState(null, "", "/");
});

function standaloneTicket() {
  vi.stubGlobal("parent", window);
  const ticket = "q".repeat(48);
  const nonce = crypto.randomUUID();
  for (const [name, content] of [
    ["ticket", ticket],
    ["nonce", nonce],
  ]) {
    const meta = document.createElement("meta");
    meta.name = "cc-lease-" + name;
    meta.content = content;
    document.head.appendChild(meta);
  }
  return { ticket, nonce };
}

it("keeps the client console on provider errors and renews only a real administrator 401", async () => {
  vi.stubGlobal("parent", window);
  window.history.replaceState(null, "", "/");
  const { routerAuthFetch, readRouterAccessToken, SERVER_AUTH_EXPIRED_EVENT } = await import("./routerAuth");
  localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
    authProvider: "password", accessToken: "owner", refreshToken: "refresh",
  }));
  const expired = vi.fn();
  const path = "/web-api/invoke/fetch_buddy_account_models";
  window.addEventListener(SERVER_AUTH_EXPIRED_EVENT, expired);
  try {
    for (const [status, code] of [[422, "provider_reauthorization_required"], [401, "provider_oauth_flow_expired"],
      [403, "provider_access_denied"], [429, "provider_rate_limited"], [502, "provider_upstream_unavailable"]] as const) {
      vi.mocked(fetch).mockResolvedValueOnce(Response.json({ code }, { status }));
      const response = await routerAuthFetch(path);
      expect(response.status).toBe(status);
      expect(await response.json()).toMatchObject({ code });
      expect(readRouterAccessToken()).toBe("owner");
    }
    expect(fetch).toHaveBeenCalledTimes(5);
    expect(expired).not.toHaveBeenCalled();
    vi.mocked(fetch)
      .mockResolvedValueOnce(Response.json({ code: "tokenswitch_auth_error" }, { status: 401 }))
      .mockResolvedValueOnce(Response.json({ accessToken: "renewed", refreshToken: "new-refresh" }))
      .mockResolvedValueOnce(Response.json({ models: [] }));
    expect((await routerAuthFetch(path)).status).toBe(200);
    expect(fetch).toHaveBeenCalledTimes(8);
    expect(readRouterAccessToken()).toBe("renewed");
    expect(expired).not.toHaveBeenCalled();
    vi.mocked(fetch).mockResolvedValue(Response.json({}, { status: 401 }));
    expect((await routerAuthFetch(path)).status).toBe(401);
    expect(expired).toHaveBeenCalledTimes(1);
    expect(readRouterAccessToken()).toBeNull();
  } finally { window.removeEventListener(SERVER_AUTH_EXPIRED_EVENT, expired); }
});

it("exchanges launch metadata once and coalesces parallel standalone rotations", async () => {
  const input = standaloneTicket();
  const auth = await import("./embeddedAuth");
  await Promise.all([auth.initializeEmbeddedAuth(), auth.initializeEmbeddedAuth()]);
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(fetch).toHaveBeenCalledWith(
    "/web-api/auth/router-exchange",
    expect.objectContaining({ body: JSON.stringify(input) }),
  );
  expect(document.querySelector('meta[name^="cc-lease-"]')).toBeNull();
  expect(location.pathname).toBe("/");
  vi.mocked(fetch).mockResolvedValue(
    Response.json({ token: "rotated", expiresAt: new Date(Date.now() + 600_000).toISOString() }),
  );
  expect(await Promise.all([auth.renewEmbeddedSession(), auth.renewEmbeddedSession()])).toEqual([true, true]);
  expect(fetch).toHaveBeenCalledTimes(2);
  expect(fetch).toHaveBeenCalledWith(
    "/web-api/auth/router-renew",
    expect.objectContaining({ headers: { "x-tokenswitch-client-web-session": "client-window-only" } }),
  );
  expect(auth.embeddedSessionToken()).toBe("rotated");
});

it("ignores a standalone renewal arriving after explicit logout", async () => {
  standaloneTicket();
  const auth = await import("./embeddedAuth");
  await auth.initializeEmbeddedAuth();
  let finish!: (response: Response) => void;
  vi.mocked(fetch).mockImplementationOnce(
    () =>
      new Promise((resolve) => {
        finish = resolve;
      }),
  );
  const renewal = auth.renewEmbeddedSession();
  auth.clearEmbeddedSession();
  finish(Response.json({ token: "late", expiresAt: new Date(Date.now() + 600_000).toISOString() }));
  expect(await renewal).toBe(false);
  expect(auth.embeddedSessionToken()).toBeNull();
  expect(auth.shouldResumeStandalone()).toBe(false);
});

it("uses only the window credential on a physical host with an old owner login", async () => {
  standaloneTicket();
  const auth = await import("./embeddedAuth");
  const { isDirectServerWebAccess } = await import("./api/auth");
  const { readRouterAccessToken, routerAuthFetch } = await import("./routerAuth");
  localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ accessToken: "owner-only" }));
  expect(isDirectServerWebAccess()).toBe(true);
  await auth.initializeEmbeddedAuth();
  expect(isDirectServerWebAccess()).toBe(false);
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ workspaceRole: "tenant" }));
  await routerAuthFetch("/web-api/context");
  const headers = new Headers(vi.mocked(fetch).mock.calls.at(-1)![1]?.headers);
  expect(headers.get("x-tokenswitch-client-web-session")).toBe("client-window-only");
  expect(headers.has("authorization")).toBe(false);
  auth.clearEmbeddedSession();
  expect(readRouterAccessToken()).toBeNull();
  expect(auth.shouldResumeStandalone()).toBe(false);
});

it("still recognizes a legacy lease alias before any login exchange", async () => {
  const auth = await import("./embeddedAuth");
  vi.stubGlobal("window", { location: { hostname: "rent-0123456789abcd012345.example.test" } });
  expect(auth.isTenantWindow()).toBe(true);
});

function ticket(nonce: string, options: { source?: unknown; origin?: string; nonce?: string } = {}) {
  window.dispatchEvent(new MessageEvent("message", { source: (options.source ?? parent) as Window,
    origin: options.origin ?? origin,
    data: { type: "cc-client-login-ticket", nonce: options.nonce ?? nonce, kind: "terminal", ticket: "one-time-ticket" },
  }));
}

it("accepts only the matching parent origin, source and nonce, and keeps credentials out of storage", async () => {
  const { initializeEmbeddedAuth, embeddedSessionToken, embeddedAuthHeaders, clearEmbeddedSession } = await import("./embeddedAuth");
  localStorage.clear();
  const ready = initializeEmbeddedAuth();
  const nonce = parent.postMessage.mock.calls[0][0].nonce;
  ticket(nonce, { origin: "https://attacker.example.test" });
  ticket(nonce, { source: window });
  ticket(nonce, { nonce: crypto.randomUUID() });
  expect(fetch).not.toHaveBeenCalled();
  ticket(nonce);
  await ready;
  expect(fetch).toHaveBeenCalledWith("/web-api/auth/router-exchange", expect.objectContaining({
    body: JSON.stringify({ ticket: "one-time-ticket", nonce }),
  }));
  expect(embeddedSessionToken()).toBe("client-window-only");
  expect(await embeddedAuthHeaders()).toEqual({ "x-tokenswitch-client-web-session": "client-window-only" });
  expect(localStorage.length).toBe(0);
  expect(window.location.href).not.toContain("one-time-ticket");
  expect(window.location.search).toContain("view=terminal");
  clearEmbeddedSession();
  expect(embeddedSessionToken()).toBeNull();
});

it("coalesces concurrent initialization and discards late credentials after logout", async () => {
  const { initializeEmbeddedAuth, embeddedSessionToken, clearEmbeddedSession } = await import("./embeddedAuth");
  const first = initializeEmbeddedAuth();
  const second = initializeEmbeddedAuth();
  expect(parent.postMessage).toHaveBeenCalledTimes(1);
  const nonce = parent.postMessage.mock.calls[0][0].nonce;
  clearEmbeddedSession();
  ticket(nonce);
  await Promise.all([first, second]);
  expect(embeddedSessionToken()).toBeNull();
});

it("keeps a confirmed tenant frame separate from an owner login after sign-out", async () => {
  const auth = await import("./embeddedAuth");
  const { getWebRuntimeContext } = await import("./runtime");
  const { readRouterAccessToken, routerAuthFetch } = await import("./routerAuth");
  localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({ accessToken: "owner-only" }));
  const ready = auth.initializeEmbeddedAuth();
  ticket(parent.postMessage.mock.calls[0][0].nonce);
  await ready;
  expect(auth.isTenantWindow()).toBe(false);
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ mode: "local-admin", workspaceRole: "tenant" }));
  await getWebRuntimeContext();
  expect(auth.isTenantWindow()).toBe(true);
  expect(parent.postMessage).toHaveBeenCalledTimes(1);
  auth.clearEmbeddedSession();
  expect(readRouterAccessToken()).toBeNull();
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({}, { status: 401 }));
  await routerAuthFetch("/web-api/context");
  const headers = new Headers(vi.mocked(fetch).mock.calls.at(-1)![1]?.headers);
  expect(headers.has("authorization")).toBe(false);
  expect(headers.has("x-tokenswitch-client-web-session")).toBe(false);
  expect(JSON.parse(localStorage.getItem("tokenswitch_router_auth_v2")!).accessToken).toBe("owner-only");
});

it("reports tenant readiness only once after exchange and explicit context confirmation", async () => {
  const auth = await import("./embeddedAuth");
  const ready = auth.initializeEmbeddedAuth();
  const nonce = parent.postMessage.mock.calls[0][0].nonce;
  auth.reportTenantReady("lease");
  expect(parent.postMessage).toHaveBeenCalledTimes(1);
  ticket(nonce);
  await ready;
  expect(parent.postMessage).toHaveBeenCalledTimes(1);
  auth.reportTenantReady("lease");
  auth.reportTenantReady("lease");
  expect(parent.postMessage).toHaveBeenCalledTimes(2);
  expect(parent.postMessage).toHaveBeenLastCalledWith({ type: "cc-client-workspace-ready", nonce, leaseId: "lease" }, origin);
});

it("reports the Provider milestone once per authenticated frame without sending Provider data", async () => {
  const auth = await import("./embeddedAuth");
  const ready = auth.initializeEmbeddedAuth();
  const nonce = parent.postMessage.mock.calls[0][0].nonce;
  auth.reportTenantProvider("lease");
  expect(parent.postMessage).toHaveBeenCalledTimes(1);
  ticket(nonce);
  await ready;
  auth.reportTenantProvider("lease");
  auth.reportTenantProvider("lease");
  expect(parent.postMessage).toHaveBeenCalledTimes(2);
  expect(parent.postMessage).toHaveBeenLastCalledWith(
    { type: "cc-client-workspace-provider", nonce, leaseId: "lease" }, origin,
  );
});

it("exchanges an owner activation ticket once and keeps the password prompt out of tenant mode", async () => {
  vi.stubGlobal("parent", window);
  window.history.replaceState(null,"","/web-api/auth/router-launch");
  for (const [name, content] of Object.entries({ticket:"one-use",nonce:"nonce",prompt:"first"})) {
    const tag = document.createElement("meta");
    tag.name = "cc-owner-" + name;
    tag.content = content;
    document.head.append(tag);
  }
  const auth=await import("./embeddedAuth");
  await Promise.all([auth.initializeEmbeddedAuth(),auth.initializeEmbeddedAuth()]);
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(location.pathname).toBe("/");
  expect(document.querySelector('meta[name^="cc-owner-"]')).toBeNull();
  expect(auth.isTenantWindow()).toBe(false);
  expect(auth.takePasswordPrompt()).toBe("first");
  expect(auth.takePasswordPrompt()).toBeUndefined();
  expect(auth.embeddedSessionToken()).toBe("client-window-only");
  expect(localStorage.length).toBe(0);
});
