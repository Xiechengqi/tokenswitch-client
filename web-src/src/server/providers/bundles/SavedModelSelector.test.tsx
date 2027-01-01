import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { SavedModelScope } from "@/lib/api/providers";
import { SavedUpstreamModelInput } from "./SavedModelSelector";

const fetchSaved = vi.hoisted(() => vi.fn());
vi.mock("@/lib/api/providers", () => ({ providersApi: { fetchSavedModels: fetchSaved } }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const scopes = (["claude", "codex"] as const).map((app) => ({
  app, providerId: "bound", providerRevision: 3, runtimeFingerprint: "fixed-" + app,
}));

it.each(["complete", "stale", "empty", "failed"])("intersects exact saved targets and preserves manual values on %s catalogs", async (mode) => {
  fetchSaved.mockReset();
  fetchSaved.mockImplementation(async (scope: SavedModelScope) => {
    const second = scope.app === "codex";
    if (second && mode === "failed") throw new Error("unavailable");
    return {
      scope, source: second ? "upstream" : "registry_coding_plan", fetchedAtMs: 1000,
      stale: second && mode === "stale",
      models: second && mode === "empty" ? [] : [
        { id: "unique", upstreamModel: scope.app + "-only" },
        { id: scope.app + "-alias", upstreamModel: "Future-V2", capabilitiesUnverified: second },
      ],
    };
  });
  const client = new QueryClient();
  const element = document.body.appendChild(document.createElement("div"));
  const root = createRoot(element);
  const choose = vi.fn();
  const render = (bindings: SavedModelScope[]) => act(async () => root.render(
    <QueryClientProvider client={client}>
      <SavedUpstreamModelInput scopes={bindings} value="manual-value" onValueChange={choose} />
    </QueryClientProvider>,
  ));
  try {
    await render(scopes);
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 10)); });
    expect(fetchSaved).toHaveBeenCalledTimes(2);
    if (mode !== "failed") {
      expect(element.textContent).toContain("Claude · ");
      expect(element.textContent).toContain("Codex · ");
    }
    const button = element.querySelector<HTMLButtonElement>('button[aria-label="' + i18n.t("buddyModels.choose") + '"]')!;
    await act(async () => button.click());
    const options = Array.from(document.querySelectorAll<HTMLButtonElement>('button[role="option"]'));
    if (mode === "failed" || mode === "empty") {
      expect(options).toHaveLength(0);
    } else {
      expect(options).toHaveLength(1);
      expect(options[0].textContent).toContain(i18n.t("savedModels.unknown"));
      expect(options[0].disabled).toBe(mode === "stale");
      await act(async () => options[0].click());
    }
    if (mode === "complete") expect(choose).toHaveBeenCalledWith("Future-V2");
    else expect(choose).not.toHaveBeenCalled();
    await render([]);
    expect(element.querySelector("input")!.value).toBe("manual-value");
    expect(document.querySelectorAll('button[role="option"]')).toHaveLength(0);
    expect(element.textContent).toContain(i18n.t("savedModels.saveBinding"));
  } finally {
    await act(async () => root.unmount());
    client.clear();
    element.remove();
  }
});

it("shows a common catalog timestamp only once", async () => {
  fetchSaved.mockImplementation(async (scope: SavedModelScope) => ({
    scope, source: "upstream", fetchedAtMs: scope.app === "claude" ? 1000 : 1420, models: [],
  }));
  const client = new QueryClient();
  const element = document.body.appendChild(document.createElement("div"));
  const root = createRoot(element);
  try {
    await act(async () => root.render(<QueryClientProvider client={client}>
      <SavedUpstreamModelInput scopes={scopes} value="" onValueChange={vi.fn()} />
    </QueryClientProvider>));
    const time = new Date(1000).toLocaleString();
    await vi.waitFor(() => expect(element.textContent).toContain(time));
    expect(element.textContent?.split(time)).toHaveLength(2);
    expect(element.textContent).toContain(i18n.t("savedModels.updated", { time }));
  } finally {
    await act(async () => root.unmount());
    client.clear();
    element.remove();
  }
});
