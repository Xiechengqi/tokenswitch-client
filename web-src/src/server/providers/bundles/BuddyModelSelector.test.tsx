import { openModelDetails } from "./modelDetails.test-helper";
import { UpstreamModelInput } from "./UpstreamModelInput";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { BuddyAccountModels } from "@/lib/api/providers";
import i18n from "@/i18n";
import { useBuddyModelCatalog } from "./BuddyModelSelector";

const mocks = vi.hoisted(() => ({ fetch: vi.fn() }));
vi.mock("@/lib/api/providers", () => ({ providersApi: { fetchBuddyAccountModels: mocks.fetch } }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

function fixture(accountId: string, id = "hy3"): BuddyAccountModels {
  return { providerType: "workbuddy_oauth", accountId, authIdentityGeneration: 1,
    models: [{ id, upstreamModel: id, displayName: `Model ${id}`, raw: { capabilities: { selectable: true, reasoningCapabilityKnown: true, reasoning: false } } }], source: "fixture", stale: false, fetchedAtMs: 1 };
}

function Harness({ account = "a", initial = "auto", product = "workbuddy_oauth", generation = 1 }: {
  account?: string; initial?: string; product?: string; generation?: number;
}) {
  const catalog = useBuddyModelCatalog(product, account, generation, true);
  const [value, setValue] = useState(initial);
  return <><UpstreamModelInput catalog={catalog} value={value} onValueChange={setValue} aria-label="fixed-model" />
    <output>{JSON.stringify(catalog.data?.models ?? [])}</output></>;
}

async function mount() {
  const container = document.createElement("div"); document.body.appendChild(container);
  const root = createRoot(container);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return {
    container,
    render: async (props: Parameters<typeof Harness>[0] = {}) => {
      await act(async () => { root.render(<QueryClientProvider client={client}><Harness {...props} /></QueryClientProvider>); });
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
    },
    close: async () => { await act(async () => root.unmount()); client.clear(); container.remove(); },
  };
}

beforeEach(() => {
  mocks.fetch.mockReset();
  mocks.fetch.mockImplementation(async ({ accountId }) => fixture(accountId));
});

describe("Buddy model selection", () => {
  it("shows model cooldown and safe changes only for the bound identity", async () => {
    const until = Date.now() + 60_000;
    const blocked = fixture("a");
    blocked.catalogExclusions = { upstream_disabled: 1, not_enabled_for_generation_identity: 2, not_reviewed_by_server: 3 };
    blocked.models[0].raw = {
      capabilities: { selectable: false, unavailableReason: "cooldown" },
      observation: { outcome: "rate_limited", observedAtMs: Date.now(), cooldownUntilMs: until },
    };
    mocks.fetch.mockResolvedValueOnce(blocked);
    const view = await mount();
    try {
      await view.render({ initial: "hy3" });
      expect(view.container.textContent).toContain(i18n.t("buddyModels.modelCooldown", { time: new Date(until).toLocaleString() }));
      expect((await openModelDetails(view.container)).textContent).toContain(i18n.t("buddyModels.excluded", { disabled: 1, identity: 2, unreviewed: 3 }));
      const refresh = view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.refresh")}"]`)!;
      await act(async () => { refresh.click(); });
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      const changes = i18n.t("buddyModels.changes", { added: 0, removed: 0, changed: 1 });
      expect((await openModelDetails(view.container)).textContent).toContain(changes);
      await view.render({ account: "b", initial: "hy3" });
      expect((await openModelDetails(view.container)).textContent).not.toContain(changes);
    } finally { await view.close(); }
  });

  it.each(["codebuddy_oauth", "workbuddy_oauth"])("shows the server reasoning policy and exact catalog default for %s", async (product) => {
    mocks.fetch.mockResolvedValue({ ...fixture("a"), models: [
      { id: "hy3", upstreamModel: "hy3", raw: { capabilities: { reasoning: true, reasoningCapabilityKnown: true, reasoningDefault: "max", reasoningDefaultSource: "defaultEffort" } } },
      { id: "text", upstreamModel: "text", raw: { capabilities: { reasoning: false, reasoningCapabilityKnown: true } } },
      { id: "unknown", upstreamModel: "unknown" },
    ] });
    const view = await mount();
    try {
      await view.render({ product, initial: "hy3" });
      expect(document.querySelector("[data-policy-detail]")).toBeNull();
      const details = await openModelDetails(view.container);
      expect(details.textContent).toContain(i18n.t("buddyModels.reasoningPolicy"));
      expect(details.textContent).toContain(i18n.t("buddyModels.reasoningDefault", { effort: "max" }));
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
      const options = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
      for (const [id, label] of [["text", "reasoningNone"], ["unknown", "reasoningUnknown"]]) {
        const option = options.find((option) => option.querySelector(".font-mono")?.textContent === id)!;
        expect(option.textContent).toContain(i18n.t(`buddyModels.${label}`));
      }
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("hy3");
    } finally { await view.close(); }
  });

  it.each(["codebuddy_oauth", "workbuddy_oauth"])("shows catalog image capabilities for %s without changing the model", async (product) => {
    mocks.fetch.mockResolvedValue({ ...fixture("a"), models: [
      { id: "vision", upstreamModel: "vision", raw: { capabilities: { images: true } } },
      { id: "text", upstreamModel: "text", raw: { capabilities: { images: false } } },
      { id: "legacy", upstreamModel: "legacy" },
    ] });
    const view = await mount();
    try {
      await view.render({ product });
      expect((await openModelDetails(view.container)).textContent).toContain(i18n.t("buddyModels.autoHint"));
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
      const options = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
      for (const [id, label] of [["vision", "imageInput"], ["text", "textInput"], ["legacy", "unknownImageInput"]]) {
        const option = options.find((option) => option.querySelector(".font-mono")?.textContent === id)!;
        expect(option.textContent).toContain(i18n.t(`buddyModels.${label}`));
      }
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("auto");
    } finally { await view.close(); }
  });

  it("disables unroutable models and auto while retaining the existing draft", async () => {
    mocks.fetch.mockResolvedValue({ ...fixture("a"), models: [
      { id: "unknown", upstreamModel: "unknown", raw: { capabilities: { selectable: false, unavailableReason: "unknown_reasoning_capability" } } },
      { id: "ambiguous", upstreamModel: "ambiguous", raw: { capabilities: { selectable: false, unavailableReason: "missing_reasoning_default" } } },
    ] });
    const view = await mount();
    try {
      await view.render({ initial: "ambiguous" });
      expect(view.container.textContent).toContain(i18n.t("buddyModels.noEligible"));
      expect(view.container.textContent).toContain(i18n.t("buddyModels.missingDefault"));
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
      const options = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
      expect(options).toHaveLength(3);
      expect(options.every(option => option.disabled)).toBe(true);
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("ambiguous");
    } finally { await view.close(); }
  });

  it("loads automatically without changing auto and saves a real ID only when selected", async () => {
    const view = await mount();
    try {
      await view.render();
      const input = view.container.querySelector<HTMLInputElement>("input")!;
      expect(input.value).toBe("auto");
      expect(mocks.fetch).toHaveBeenCalledTimes(1);
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
      const option = document.querySelector<HTMLButtonElement>('[role="option"][aria-selected="false"]')!;
      expect(option.textContent).toContain("hy3");
      await act(async () => option.click());
      expect(input.value).toBe("hy3");
    } finally { await view.close(); }
  });

  it("never displays a previous account's late response after an unsaved account switch", async () => {
    let finishA!: (value: BuddyAccountModels) => void;
    let signalA: AbortSignal | undefined;
    mocks.fetch.mockImplementation(({ accountId }, _force, signal) => {
      if (accountId === "a") { signalA = signal; return new Promise((resolve) => { finishA = resolve; }); }
      return Promise.resolve(fixture(accountId, "new-account-model"));
    });
    const view = await mount();
    try {
      await view.render({ account: "a" });
      await view.render({ account: "b" });
      expect(signalA?.aborted).toBe(true);
      await act(async () => { finishA(fixture("a", "old-account-model")); });
      expect(view.container.textContent).toContain("new-account-model");
      expect(view.container.textContent).not.toContain("old-account-model");
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("auto");
    } finally { await view.close(); }
  });

  it("preserves a saved model on failure and makes manual refresh bypass fresh cache", async () => {
    mocks.fetch.mockRejectedValueOnce(new Error("offline"));
    const view = await mount();
    try {
      await view.render({ initial: "old-model" });
      expect(view.container.textContent).toContain("offline");
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("old-model");
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.refresh")}"]`)!.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(mocks.fetch.mock.lastCall?.[1]).toBe(true);
      expect(view.container.textContent).toContain(i18n.t("buddyModels.missing"));
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("old-model");
    } finally { await view.close(); }
  });

  it.each(["codebuddy_oauth", "workbuddy_oauth"])("removes cached candidates after a rejected %s refresh without changing the draft", async (product) => {
    const view = await mount();
    try {
      await view.render({ product, initial: "hy3" });
      expect(view.container.querySelector("output")!.textContent).toContain("hy3");
      mocks.fetch.mockRejectedValueOnce(new Error("denied"));
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.refresh")}"]`)!.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      expect(view.container.textContent).toContain("denied");
      expect(view.container.querySelector("output")!.textContent).toBe("[]");
      expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("hy3");
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
      const options = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
      expect(options).toHaveLength(1);
      expect(options[0].disabled).toBe(true);
    } finally { await view.close(); }
  });

  it("does not carry a pending manual refresh flag to another account", async () => {
    let finish!: (value: BuddyAccountModels) => void;
    mocks.fetch.mockImplementation(({ accountId }, force) => force && accountId === "a"
      ? new Promise((resolve) => { finish = resolve; }) : Promise.resolve(fixture(accountId)));
    const view = await mount();
    try {
      await view.render();
      await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.refresh")}"]`)!.click());
      await view.render({ account: "b" });
      expect(mocks.fetch.mock.lastCall?.[0].accountId).toBe("b");
      expect(mocks.fetch.mock.lastCall?.[1]).toBe(false);
      await act(async () => { finish(fixture("a", "old-refreshed-model")); });
      expect(view.container.textContent).not.toContain("old-refreshed-model");
    } finally { await view.close(); }
  });

  it("isolates product/generation changes, explains empty and stale catalogs, and waits for an account", async () => {
    const view = await mount();
    try {
      await view.render({ account: "" });
      expect(mocks.fetch).not.toHaveBeenCalled();
      expect(view.container.textContent).toContain(i18n.t("buddyModels.selectAccount"));
      mocks.fetch.mockResolvedValueOnce({ ...fixture("a"), models: [] });
      await view.render();
      expect(view.container.textContent).toContain(i18n.t("buddyModels.empty"));
      mocks.fetch.mockResolvedValueOnce({ ...fixture("a"), authIdentityGeneration: 2, stale: true });
      await view.render({ generation: 2 });
      expect(mocks.fetch).toHaveBeenCalledTimes(2);
      expect(view.container.textContent).toContain(i18n.t("buddyModels.stale", { time: new Date(1).toLocaleString() }));
      await view.render({ product: "codebuddy_oauth", generation: 2 });
      expect(mocks.fetch).toHaveBeenCalledTimes(3);
    } finally { await view.close(); }
  });
});

it("renders a real zero rate and active promotion rules without reviving expired offers", async () => {
  const result = fixture("a");
  const offer = { label: "Current", rate: 0, windows: ["23:00–08:00"], timezone: "UTC", from: null, until: null };
  result.pricing = { hy3: { rate: 0, floating: false, tier: "Pro", offers: [offer,
    { ...offer, label: "Expired offer", until: "2000-01-01T00:00:00Z" }] } };
  mocks.fetch.mockResolvedValueOnce(result);
  const view = await mount();
  try {
    await view.render({ initial: "hy3" });
    const details = await openModelDetails(view.container);
    expect(details.textContent).toContain("0× · Pro");
    expect(details.textContent).toContain("23:00–08:00");
    expect(details.textContent).not.toContain("Expired offer");
  } finally { await view.close(); }
});

it.each(["workbuddy_oauth", "codebuddy_oauth"])("keeps %s comparison rows searchable but disabled and explains drift", async (product) => {
  const data = fixture("a");
  data.models[0].raw!.capabilities!.contextWindow = 128000;
  data.discovery = {
    site: "cn", revision: "active", comparisonRevision: "comparison", agent: "cli", legacy: false,
    total: 3, active: ["hy3", "future"],
    rows: [
      { id: "future", displayName: "Future", reason: "not_reviewed_by_server" },
      { id: "disabled", displayName: "Hidden", reason: "upstream_disabled" },
      { id: "desktop", displayName: "Desktop", reason: "comparison_only" },
    ],
    comparison: { available: true, total: 2, added: ["desktop"], removed: ["future"] },
  };
  mocks.fetch.mockResolvedValue(data);
  const view = await mount();
  try {
    await view.render({ product, initial: "future" });
    const details = await openModelDetails(view.container);
    expect(details.textContent).toContain("+ desktop");
    expect(details.textContent).toContain("− future");
    expect(view.container.textContent).toContain(i18n.t("buddyModels.reasons.not_reviewed_by_server"));
    expect(view.container.textContent).not.toContain(i18n.t("buddyModels.missing"));
    await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
    const options = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
    const tab = (key: string) => Array.from(document.querySelectorAll<HTMLButtonElement>("button[aria-pressed]"))
      .find(button => button.textContent === i18n.t(`buddyModels.filters.${key}`))!;
    expect(options()).toHaveLength(5);
    expect(options().filter(row => row.disabled)).toHaveLength(3);
    expect(options()[1].textContent).toContain((128000).toLocaleString());
    await act(async () => tab("restricted").click());
    expect(options()).toHaveLength(3);
    expect(options().every(row => row.disabled)).toBe(true);
    expect(options()[2].textContent).toContain(i18n.t("buddyModels.reasons.comparison_only"));
    await act(async () => options()[2].click());
    expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("future");
    await act(async () => tab("selectable").click());
    expect(options()).toHaveLength(1);
    expect(options()[0].textContent).toContain("hy3");
    await act(async () => options()[0].click());
    expect(view.container.querySelector<HTMLInputElement>("input")!.value).toBe("hy3");
  } finally {
    await view.close();
  }
});

it("does not report comparison downtime and recovery as catalog changes", async () => {
  const data = (available: boolean): BuddyAccountModels => ({
    ...fixture("a"),
    discovery: {
      site: "cn", revision: "active", comparisonRevision: "comparison", agent: "cli", legacy: false,
      total: 2, active: ["hy3", "future"],
      rows: [
        { id: "future", reason: "not_reviewed_by_server", comparisonChannel: available },
        ...(available ? [{ id: "desktop", reason: "comparison_only" as const }] : []),
      ],
      comparison: available
        ? { available: true, total: 3, added: ["desktop"], removed: [] }
        : { available: false },
    },
  });
  mocks.fetch.mockResolvedValueOnce(data(true)).mockResolvedValueOnce(data(false)).mockResolvedValueOnce(data(true));
  const view = await mount();
  try {
    await view.render();
    for (const available of [false, true]) {
      const refresh = view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.refresh")}"]`)!;
      await act(async () => refresh.click());
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
      const details = await openModelDetails(view.container);
      expect(details.textContent).toContain(available ? "+ desktop" : i18n.t("buddyModels.comparisonFailed"));
      expect(details.textContent).toContain(i18n.t("buddyModels.changes", { added: 0, removed: 0, changed: 0 }));
    }
  } finally { await view.close(); }
});

it("keeps a pending-only result visible after an unavailable comparison", async () => {
  const data = fixture("a");
  data.models = [];
  data.discovery = {
    site: "intl", revision: "active", comparisonRevision: "comparison", agent: "cli", legacy: false,
    total: 1, active: ["pending"],
    rows: [{ id: "pending", reason: "not_reviewed_by_server" }],
    comparison: { available: false },
  };
  mocks.fetch.mockResolvedValue(data);
  const view = await mount();
  try {
    await view.render();
    expect(view.container.textContent).toContain(i18n.t("buddyModels.noEligible"));
    expect((await openModelDetails(view.container)).textContent).toContain(i18n.t("buddyModels.comparisonFailed"));
    await act(async () => view.container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("buddyModels.choose")}"]`)!.click());
    const options = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
    expect(options).toHaveLength(2);
    expect(options.every(row => row.disabled)).toBe(true);
    expect(options[1].textContent).toContain("pending");
  } finally { await view.close(); }
});
