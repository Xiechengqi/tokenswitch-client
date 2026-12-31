import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { subscriptionApi, type CachedOauthQuota } from "@/lib/api/subscription";
import { useClaudeOauthQuota } from "@/lib/query/subscription";
import { useOauthQuotaRefreshBridge } from "./useOauthQuotaRefreshBridge";

const events = vi.hoisted(() => new Map<string, (event: unknown) => void>());
vi.mock("./useServerEvent", () => ({ useServerEvent: (name: string, handler: (event: unknown) => void) => events.set(name, handler) }));

it("reloads the failed observation over SSE without another upstream request", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const client = new QueryClient();
  const container = document.createElement("div");
  const root = createRoot(container);
  const identity = { authProvider: "claude_oauth", accountId: "fixture", authIdentityGeneration: 1 } as const;
  const cached = { ...identity, quota: { success: true, credentialStatus: "valid" } } as CachedOauthQuota;
  const read = vi.spyOn(subscriptionApi, "getCachedOauthQuota").mockResolvedValue(cached);
  const fetch = vi.spyOn(subscriptionApi, "refreshOauthQuota").mockResolvedValue(null);
  function Observer() {
    useOauthQuotaRefreshBridge();
    const { data } = useClaudeOauthQuota({ authBinding: { source: "managed_account", ...identity } });
    return data?.refreshFailure?.reason || "current";
  }
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><Observer /></QueryClientProvider>));
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)); });
    expect(read).toHaveBeenCalledOnce();
    read.mockResolvedValue({ ...cached, quota: { ...cached.quota, success: false, credentialStatus: "not_found",
      refreshFailure: { reason: "network", atMs: Date.now() } } });
    await act(async () => {
      events.get("oauth-quota-updated")!({ ...identity, success: false });
      await new Promise(resolve => setTimeout(resolve, 10));
    });
    expect(read).toHaveBeenCalledTimes(2);
    expect(fetch).not.toHaveBeenCalled();
    expect(container.textContent).toBe("network");
  } finally {
    await act(async () => root.unmount());
    client.clear();
    events.clear();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
