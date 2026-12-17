import { afterEach, expect, it, vi } from "vitest";

const key = "tokenswitch_client_binding";
const auth = "tokenswitch_router_auth_v2";
afterEach(() => {
  localStorage.clear();
  vi.unstubAllGlobals();
  vi.resetModules();
});
it("pins the document and clears inherited credentials before the first authenticated request", async () => {
  const binding = "b".repeat(64);
  localStorage.setItem(auth, "old-session");
  localStorage.setItem("tokenswitch_client_token", "old-local-token");
  const request = vi.fn(async () => Response.json({ binding, reused: true }));
  vi.stubGlobal("fetch", request);
  const api = await import("./clientBinding");
  await Promise.all([
    api.initializeClientBinding(),
    api.initializeClientBinding(),
  ]);
  expect(request).toHaveBeenCalledOnce();
  expect(request).toHaveBeenCalledWith(
    "/web-api/router/client-binding",
    expect.objectContaining({ credentials: "omit", redirect: "error" }),
  );
  expect(localStorage.getItem(auth)).toBeNull();
  expect(localStorage.getItem("tokenswitch_client_token")).toBeNull();
  expect(api.clientBindingHeaders()["x-client-binding"]).toBe(binding);
  localStorage.setItem(key, "c".repeat(64));
  expect(api.clientBindingHeaders).toThrow();
});
it("retains this installation's existing session across a normal reload", async () => {
  const binding = "d".repeat(64);
  localStorage.setItem(key, binding);
  localStorage.setItem(auth, "active-session");
  vi.stubGlobal("fetch", async () => Response.json({ binding, reused: true }));
  const { initializeClientBinding } = await import("./clientBinding");
  await initializeClientBinding();
  expect(localStorage.getItem(auth)).toBe("active-session");
});
