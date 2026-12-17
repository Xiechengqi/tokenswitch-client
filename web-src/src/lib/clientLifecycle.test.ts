import { afterEach, expect, it, vi } from "vitest";
import { cleanupStatus, lifecycleRequest } from "./clientLifecycle";
import { apiFetch } from "./runtime";
vi.mock("./runtime", () => ({ apiFetch: vi.fn() }));
vi.mock("./api/auth", () => ({ isRemoteWebMode: () => true }));
afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});
it("passes rental conflicts to the confirmation dialog", async () => {
  vi.mocked(apiFetch).mockResolvedValue(
    Response.json(
      { code: "client_rental_active", message: "busy" },
      { status: 409 },
    ),
  );
  await expect(
    lifecycleRequest("preview", { action: "uninstall" }),
  ).rejects.toMatchObject({ name: "client_rental_active" });
});
it("only polls with operation proof and ignores a response for another operation", async () => {
  const request = vi.fn(async () =>
    Response.json({
      operationId: "other",
      action: "uninstall",
      cleanup: "completed",
    }),
  );
  vi.stubGlobal("fetch", request);
  const value = await cleanupStatus(
    { action: "uninstall", label: "figode", operationId: "id1", poll: "proof" },
    new AbortController().signal,
  );
  expect(value).toBeUndefined();
  expect(apiFetch).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledWith(
    "/web-api/lifecycle/operations/id1",
    expect.objectContaining({
      credentials: "omit",
      headers: { "x-client-operation": "proof" },
    }),
  );
});
