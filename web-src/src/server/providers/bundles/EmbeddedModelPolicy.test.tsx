import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { WorkspaceScope } from "@/lib/workspaceScope";
import { familyById } from "@/server/providerRegistry";
import type { ProviderBundleEditorDraft } from "./bundleDraft";
import { customBundleFixture } from "./editorTestUtils";
import { EmbeddedModelPolicy } from "./EmbeddedModelPolicy";

const api = vi.hoisted(() => ({ list: vi.fn(), upsertBundle: vi.fn(), getBundleDeletePreview: vi.fn() }));
vi.mock("@/lib/api/share", () => ({ shareApi: api }));
vi.mock("@/lib/api/providers", () => ({ providersApi: api }));
vi.mock("@/lib/embeddedAuth", () => ({ embeddedSessionToken: () => true, initializeEmbeddedAuth: async () => {} }));
vi.mock("@/lib/query", () => ({ useManagedAccountsQuery: () => ({}) }));
vi.mock("./useBundleModelCatalogs", () => ({ useBundleModelCatalogs: () => ({}) }));
vi.mock("./BundleModelPolicyFields", () => ({
  BundleModelPolicyFields: ({ draft, setDraft }: { draft: ProviderBundleEditorDraft; setDraft: (d: ProviderBundleEditorDraft) => void }) => <>
    <button id="fixed" onClick={() => setDraft({ ...draft, modelPolicy: "single", upstreamModel: "large" })} />
    <button id="filter" onClick={() => setDraft({ ...draft, requestFilter: { mode: "denylist", models: ["large"] } })} />
  </>,
}));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
const target = { origin: "https://router.example", shareId: "sold", bundleId: "custom-bundle", interfaces: true, language: "en" } as const;
const sale = { affectedBuyers: 1, daily: {}, token: { status: "active" } };
const share = { id: target.shareId, bindings: { codex: target.bundleId }, app: "codex", marketSale: sale };

let cleanup: () => Promise<void>;
afterEach(async () => {
  await cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.resetAllMocks();
});

async function mount(role: "owner" | "tenant" = "owner") {
  await i18n.changeLanguage("en");
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const send = vi.spyOn(window.parent, "postMessage").mockImplementation(() => {});
  const bundle = customBundleFixture();
  api.list.mockResolvedValue([share]);
  api.getBundleDeletePreview.mockResolvedValue({ bundleId: bundle.id, shareIds: [share.id] });
  api.upsertBundle.mockResolvedValue({ ...bundle, revision: 2 });
  const client = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } });
  client.setQueryData(["embedded-model-policy", share.id, bundle.id], { bundle, family: familyById(bundle.familyId) });
  const container = document.createElement("div");
  const root = createRoot(container);
  cleanup = async () => { await act(async () => root.unmount()); client.clear(); };
  const edit = (id: string) => act(async () => container.querySelector<HTMLButtonElement>("#" + id)!.click());
  const receive = (msg: object) => act(async () => {
    window.dispatchEvent(new MessageEvent("message", { origin: target.origin, source: window.parent,
      data: { channel: "cc-share-model-policy-v1", shareId: share.id, bundleId: bundle.id, ...msg } }));
  });
  await act(async () => root.render(<WorkspaceScope.Provider value={{ role, commands: null }}>
    <QueryClientProvider client={client}><EmbeddedModelPolicy target={target} authorized /></QueryClientProvider>
  </WorkspaceScope.Provider>));
  await receive({ type: "interfaces", apps: {
    codex: { providerId: bundle.id, enabled: true, locked: false, providerDisabled: false },
  } });
  expect(send).toHaveBeenCalledWith(expect.objectContaining({ type: "state", dirty: false, review: true }), target.origin);
  const request = async (type: "review" | "save", closing: string[] = []) => {
    const requestId = crypto.randomUUID();
    await receive(type === "save" ? { type, requestId } : { type, requestId, closing });
    const reply = send.mock.calls.find(([msg]) => msg.requestId === requestId)?.[0];
    expect(reply?.type).toBe(type === "review" ? "review" : "result");
    if (type === "review") expect(api.upsertBundle).not.toHaveBeenCalled();
    return reply;
  };
  return { request, edit };
}

describe("EmbeddedModelPolicy", () => {
  it("reviews a fixed model for the requested share without changing the draft", async () => {
    const { edit, request } = await mount();
    api.list.mockResolvedValue([{ id: "other" }, share]);
    await edit("fixed");
    const { notice } = await request("review");
    expect(notice).toEqual({
      title: "1 paying buyer is using this service",
      lines: ["Codex fixed model · Buyer’s choice → large"],
      details: [i18n.t("providerBundle.marketEdit.daily")],
    });
    expect((await request("review")).notice).toEqual(notice);
  });

  it("reviews a narrower model filter with the whole rental terms", async () => {
    const { edit, request } = await mount();
    api.list.mockResolvedValue([{ ...share, wholeRental: {} }]);
    await edit("filter");
    expect((await request("review")).notice).toMatchObject({
      lines: [i18n.t("providerBundle.marketEdit.filter", { app: "Codex" })],
      details: [i18n.t("providerBundle.marketEdit.whole")],
    });
  });

  it("reviews a closing interface once without a model, upstream or metered warning", async () => {
    const { edit, request } = await mount();
    const disabled = { lines: [i18n.t("providerBundle.marketEdit.disabled", { app: "Codex" })], details: [] };
    expect((await request("review", ["codex"])).notice).toMatchObject(disabled);
    await edit("fixed");
    expect((await request("review", ["codex"])).notice).toMatchObject(disabled);
    expect((await request("review")).notice.lines[0]).toContain("large");
  });

  it("ignores disabled or differently bound interfaces", async () => {
    const { request } = await mount();
    api.list.mockResolvedValue([{ ...share, bindings: { claude: target.bundleId, codex: "other" } }]);
    expect(await request("review", ["claude", "codex"])).not.toHaveProperty("notice");
  });

  it.each([
    ["no buyers", [{ ...share, marketSale: { ...sale, affectedBuyers: 0 } }]],
    ["no marketSale", [{ ...share, marketSale: undefined }]],
    ["a missing share", [{ ...share, id: "other" }]],
    ["a failed share read", null],
  ] as const)("returns no notice for %s", async (_, rows) => {
    const { edit, request } = await mount();
    if (rows) api.list.mockResolvedValue(rows);
    else api.list.mockRejectedValue(new Error("offline"));
    await edit("fixed");
    expect(await request("review", ["codex"])).not.toHaveProperty("notice");
    expect(api.list).toHaveBeenCalledTimes(1);
  });

  it("returns no notice for a tenant without reading shares", async () => {
    const { request } = await mount("tenant");
    expect(await request("review", ["codex"])).not.toHaveProperty("notice");
    expect(api.list).not.toHaveBeenCalled();
  });

  it("saves a listed provider once without review for an older Router", async () => {
    const { edit, request } = await mount();
    await edit("fixed");
    expect(await request("save")).toMatchObject({ ok: true });
    expect(api.upsertBundle).toHaveBeenCalledTimes(1);
    expect(api.list).not.toHaveBeenCalled();
  });
});
