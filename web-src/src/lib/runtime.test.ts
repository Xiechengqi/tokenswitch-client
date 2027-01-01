import { afterEach, describe, expect, it, vi } from "vitest";
import { HttpResponseError, jsonFetch, invokeCommand, readToken, writeToken } from "./runtime";

vi.mock("@/lib/api/auth", () => ({ isRemoteWebMode: () => false }));
vi.mock("@/lib/routerAuth", () => ({
  clientRequestUrl: (path: string) => new URL(path,window.location.origin),
  clearRouterSessionTokens: vi.fn(),
  readRouterAccessToken: () => null,
  routerAuthFetch: vi.fn(),
}));
afterEach(() => vi.unstubAllGlobals());

describe("structured HTTP errors", () => {
  it("keeps local login on provider errors and clears it on administrator 401", async () => {
    const path = "/web-api/invoke/fetch_buddy_account_models";
    const fetch = vi.fn();
    vi.stubGlobal("fetch", fetch);
    writeToken("local-admin");
    try {
      for (const status of [422, 401]) {
        const code = "provider_reauthorization_required";
        fetch.mockResolvedValueOnce(Response.json({ error: { code } }, { status }));
        await expect(jsonFetch(path)).rejects.toMatchObject({ code, status });
        expect(readToken()).toBe("local-admin");
      }
      fetch.mockResolvedValueOnce(Response.json({ code: "tokenswitch_auth_error" }, { status: 401 }));
      await expect(jsonFetch(path)).rejects.toMatchObject({ status: 401 });
      expect(readToken()).toBeNull();
      expect(fetch).toHaveBeenCalledTimes(3);
    } finally { writeToken(null); }
  });
  it("forwards readonly quota preview cancellation without caching its private response",async()=>{
    const controller=new AbortController();const fetch=vi.fn().mockResolvedValue(Response.json({ready:false}));
    vi.stubGlobal("fetch",fetch);
    await invokeCommand("preview_share_value_quota",{shareId:"share",expectedConfigRevision:1},{signal:controller.signal,cache:"no-store"});
    expect(fetch).toHaveBeenCalledWith("/web-api/invoke/preview_share_value_quota",expect.objectContaining({signal:controller.signal,cache:"no-store",method:"POST"}));
  });
  it.each([
    {
      error: "authentication mismatch",
      code: "tokenswitch_share_credential_source_mismatch",
      details: { reason: "auth_mismatch" },
      retryable: false,
    },
    {
      error: {
        message: "authentication mismatch",
        code: "tokenswitch_share_credential_source_mismatch",
        details: { reason: "auth_mismatch" },
        retryable: false,
      },
    },
  ])("preserves message, code and safe diagnostics", async (body) => {
    vi.stubGlobal(
      "fetch",
      vi
        .fn()
        .mockResolvedValue(new Response(JSON.stringify(body), { status: 409 })),
    );
    await expect(
      jsonFetch("/web-api/invoke/validate_provider_bundle_draft"),
    ).rejects.toMatchObject({
      name: "HttpResponseError",
      status: 409,
      detail: "authentication mismatch",
      message: expect.stringContaining("authentication mismatch"),
      code: "tokenswitch_share_credential_source_mismatch",
      details: { reason: "auth_mismatch" },
      retryable: false,
    });
  });
  it("handles malformed/non-JSON error bodies without losing the status", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(new Response("bad gateway", { status: 502 })),
    );
    await expect(jsonFetch("/web-api/invoke/example")).rejects.toMatchObject({
      status: 502,
      detail: "bad gateway",
      message: expect.stringContaining("bad gateway"),
    });
    expect(new HttpResponseError("legacy", 409).code).toBeUndefined();
  });
});

describe("console read admission", () => {
  it("limits background reads to two, cancels queued work and bypasses writes", async () => {
    const pending: Array<() => void> = [];
    const fetch = vi.fn((url: string) => {
      if (url.endsWith("/save_settings")) return Promise.resolve(Response.json(true));
      return new Promise<Response>((resolve) => {
        pending.push(() => resolve(Response.json({})));
      });
    });
    vi.stubGlobal("fetch", fetch);
    const first = invokeCommand("get_provider_bundles");
    const second = invokeCommand("get_settings");
    const controller = new AbortController();
    const queued = invokeCommand("get_admin_version_info", { checkRemote: false }, {
      signal: controller.signal,
    });
    const final = invokeCommand("get_server_store_authority");
    expect(fetch).toHaveBeenCalledTimes(2);
    await expect(invokeCommand("save_settings", { settings: {} })).resolves.toBe(true);
    controller.abort();
    await expect(queued).rejects.toMatchObject({ name: "AbortError" });
    pending.shift()!();
    await first;
    expect(fetch.mock.calls.map(([url]) => url.split("/").pop())).toEqual([
      "get_provider_bundles", "get_settings", "save_settings", "get_server_store_authority",
    ]);
    pending.forEach((resolve) => resolve());
    await Promise.all([second, final]);
  });

  it("never dispatches a queued read under replacement credentials", async () => {
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const fetch = vi.fn(async () => { await gate; return Response.json({}); });
    vi.stubGlobal("fetch", fetch);
    localStorage.setItem("tokenswitch_client_token", "first");
    try {
      const first = invokeCommand("list_shares");
      const second = invokeCommand("auth_list_accounts");
      const queued = invokeCommand("get_settings");
      localStorage.setItem("tokenswitch_client_token", "replacement");
      release();
      await expect(queued).rejects.toMatchObject({ name: "AbortError" });
      await Promise.all([first, second]);
      expect(fetch).toHaveBeenCalledTimes(2);
      await invokeCommand("get_settings");
      expect(fetch).toHaveBeenCalledTimes(3);
    } finally {
      localStorage.removeItem("tokenswitch_client_token");
    }
  });
});
