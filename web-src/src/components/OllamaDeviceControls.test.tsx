import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { OllamaDeviceStatus, ProviderResource } from "@/lib/api/providers";
import { familyById } from "@/server/providerRegistry";
import {
  createProviderBundleDraft,
  validateProviderBundleDraft,
} from "@/server/providers/bundles/bundleDraft";
import OllamaQuotaFooter from "./OllamaQuotaFooter";

const mocks = vi.hoisted(() => ({ manage: vi.fn() }));
vi.mock("@/lib/api/providers", () => ({
  providersApi: { manageOllamaDevice: mocks.manage },
}));
vi.mock("@/lib/query/ollama", () => ({
  ollamaCloudKeys: { all: ["ollamaCloud"] },
  useOllamaQuota: () => ({}),
  useRefreshOllamaQuota: () => ({}),
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

it("saves a device draft without a key and operates on the observed binding revision", async () => {
  const draft = createProviderBundleDraft(familyById("family.ollama_device")!);
  draft.name = "Ollama";
  expect(Object.keys(draft.secrets)).toEqual([]);
  expect(validateProviderBundleDraft(draft)).toBeNull();
  const resource = {
    app: "codex",
    provider: { id: "device" },
    profileId: "codex.ollama_device",
    revision: 1,
  } as ProviderResource;
  const states: Record<string, OllamaDeviceStatus> = {
    status: {
      status: "unconfigured",
      credentialGeneration: 0,
      providerRevision: 1,
    },
    start: {
      status: "pending",
      credentialGeneration: 1,
      providerRevision: 2,
      connectUrl: "https://ollama.com/connect?key=test",
    },
    confirm: {
      status: "connected",
      credentialGeneration: 2,
      providerRevision: 3,
    },
    revoke: {
      status: "unconfigured",
      credentialGeneration: 3,
      providerRevision: 4,
    },
  };
  mocks.manage.mockImplementation(async (_resource, op: string) => states[op]);
  const container = document.createElement("div");
  const root = createRoot(container);
  const client = new QueryClient();
  const flush = () =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
  const click = async (label: string) => {
    const button = [...container.querySelectorAll("button")].find(
      (b) => b.textContent === i18n.t(label),
    );
    expect(button).toBeDefined();
    await act(async () => button!.click());
    await flush();
  };
  try {
    await act(async () =>
      root.render(
        <QueryClientProvider client={client}>
          <OllamaQuotaFooter resource={resource} />
        </QueryClientProvider>,
      ),
    );
    await flush();
    await click("provider.ollama.startSignIn");
    expect(container.querySelector("a")?.href).toBe(states.start.connectUrl);
    await click("provider.ollama.checkSignIn");
    expect(container.querySelector("a")).toBeNull();
    await click("provider.ollama.revoke");
    expect(mocks.manage.mock.calls.slice(1)).toEqual([
      [resource, "start", states.status],
      [resource, "confirm", states.start],
      [resource, "revoke", states.confirm],
    ]);
  } finally {
    await act(async () => root.unmount());
    client.clear();
  }
});
