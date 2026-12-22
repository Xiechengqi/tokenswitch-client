import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { parseGrantPreview, type GrantPreview, type GrantPreviewInput } from "@/lib/grant-capability-preview";
import contract from "../../../../tests/fixtures/share-grant-capabilities-v14.json";
import type { ShareOperation } from "@/lib/share-capabilities";
import { GrantCapabilityFields } from "./GrantCapabilityFields";

const mock = vi.hoisted(() => ({ preview: vi.fn() }));
vi.mock("@/lib/api/share", () => ({ shareApi: { previewGrantCapabilities: mock.preview } }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const search = "tool.web_search";
let container: HTMLDivElement;
let root: Root;
beforeEach(async () => {
  mock.preview.mockReset();
  await i18n.changeLanguage("en");
  vi.useFakeTimers();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
});

function reply(rows: GrantPreview["rows"], unavailable = false): GrantPreview {
  return { displayVersion: 3, shareId: "share", configRevision: 7, subject: "alice@example.com", ready: true, unavailable, rows };
}

it("reads the shared v14 grant preview and rejects a different subject", () => {
  const candidate = parseGrantPreview(contract.candidate, "share-v14", contract.candidateRequest);
  expect(candidate.rows[0].needsReconfirm).toBe(true);
  expect(candidate.rows[1].available).toBe(false);
  expect(() => parseGrantPreview(contract.candidate, "share-v14", { ...contract.candidateRequest, subject: "bob@example.com" })).toThrow();
  const review = parseGrantPreview(contract.review, "share-v14", contract.reviewRequest as GrantPreviewInput);
  expect(review.requiredAcknowledgements?.map(row => row.scope)).toEqual(["alice@example.com"]);
  expect(contract.reviewRequest.grantCapabilityEdits["bob@example.com"].operations).toEqual([]);
});

function Fixture({ initial = [], usd = false, pricing }: { initial?: ShareOperation[]; usd?: boolean; pricing?: string }) {
  const [operations, setOperations] = useState(initial);
  const [reconfirm, setReconfirm] = useState<ShareOperation[]>([]);
  return <GrantCapabilityFields shareId="share" revision={7} email="alice@example.com" operations={operations} reconfirm={reconfirm}
    activePricingRevision={pricing} quota={usd ? "usd" : "tokens"} onChange={setOperations} onReconfirm={operation => setReconfirm([operation])} />;
}

async function render(initial?: ShareOperation[]) {
  await act(async () => root.render(<Fixture initial={initial} />));
  await act(async () => vi.advanceTimersByTimeAsync(200));
}

it("edits only current supported operations and shows the Token cost warning", async () => {
  mock.preview.mockResolvedValue(reply([{ operation: search, available: true, selected: false, needsReconfirm: false }]));
  await render();
  const button = container.querySelector('button[role="switch"]') as HTMLButtonElement;
  expect(button.getAttribute("aria-checked")).toBe("false");
  await act(async () => button.click());
  expect(button.getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("Token limits do not cover media quantities or tool calls.");
  expect(mock.preview.mock.calls[0][1]).toMatchObject({ subject: "alice@example.com", expectedConfigRevision: 7 });
});

it("distinguishes a failed read from a verified empty account and can retry", async () => {
  mock.preview.mockRejectedValueOnce(new Error("offline")).mockResolvedValueOnce(reply([]));
  await render();
  const retry = [...container.querySelectorAll("button")].find(button => /retry/i.test(button.textContent ?? ""))!;
  expect(retry).toBeTruthy();
  await act(async () => retry.click());
  await act(async () => vi.advanceTimersByTimeAsync(200));
  expect(container.querySelector("fieldset")).toBeNull();
});

it("retains a disabled binding for removal without allowing it back on", async () => {
  mock.preview.mockResolvedValue(reply([{ operation: search, available: false, selected: true, needsReconfirm: false }]));
  await render([search]);
  const button = container.querySelector('button[role="switch"]') as HTMLButtonElement;
  expect(container.textContent).toContain("You can remove permission");
  expect(button.getAttribute("aria-checked")).toBe("true");
  await act(async () => button.click());
  expect(button.getAttribute("aria-checked")).toBe("false");
  expect(button.disabled).toBe(true);
});

it("allows removing saved permissions when the candidate lookup is unreachable", async () => {
  mock.preview.mockRejectedValue(new Error("offline"));
  await render([search]);
  const button = container.querySelector<HTMLButtonElement>('button[role="switch"]')!;
  expect(button.disabled).toBe(false);
  await act(async () => button.click());
  expect(container.querySelector('button[role="switch"]')).toBeNull();
  expect(container.textContent).toContain("Available operations could not be confirmed.");
});

function imagePreview(ready: boolean) {
  return reply((["image.generate", "image.edit"] as const).map(operation => ({
    operation, available: true, selected: false, needsReconfirm: false, usdAvailable: ready,
    codexBilling: ["claude", "codex"].map(app => ({
      app, binding: "a".repeat(64), routes: [], status: ready ? "ready" : "price", boundedDefaults: ready,
    })),
  })));
}

async function renderPricing(pricing: string, usd = true) {
  await act(async () => root.render(<Fixture usd={usd} pricing={pricing} />));
  await act(async () => vi.advanceTimersByTimeAsync(200));
}

it("rechecks USD image permissions on tariff activation without a Share edit or an automatic grant", async () => {
  mock.preview.mockResolvedValueOnce(imagePreview(false)).mockResolvedValueOnce(imagePreview(true)).mockResolvedValue(imagePreview(false));
  const switches = () => [...container.querySelectorAll<HTMLButtonElement>('button[role="switch"]')];
  await renderPricing("old");
  expect(switches().map(s => s.disabled)).toEqual([true, true]);
  await renderPricing("old");
  expect(mock.preview).toHaveBeenCalledTimes(1);
  await renderPricing("new");
  expect(mock.preview).toHaveBeenCalledTimes(2);
  expect(switches().map(s => s.disabled)).toEqual([false, false]);
  expect(switches().map(s => s.getAttribute("aria-checked"))).toEqual(["false", "false"]);
  await act(async () => switches()[0].click());
  await renderPricing("withdrawn");
  expect(switches()[0].getAttribute("aria-checked")).toBe("true");
  expect(switches().map(s => s.disabled)).toEqual([false, true]);
  await act(async () => switches()[0].click());
  expect(switches()[0].disabled).toBe(true);
});

it("ignores an out-of-order response after a price change", async () => {
  let finishOld!: (result: GrantPreview) => void;
  mock.preview.mockReturnValueOnce(new Promise<GrantPreview>(resolve => { finishOld = resolve; }))
    .mockResolvedValueOnce(imagePreview(false));
  await renderPricing("old");
  await renderPricing("withdrawn");
  expect(mock.preview.mock.calls[0][2].aborted).toBe(true);
  await act(async () => finishOld(imagePreview(true)));
  expect(container.querySelector<HTMLButtonElement>('button[role="switch"]')!.disabled).toBe(true);
  expect(container.textContent).not.toContain("Default rates verified");
});

it("refreshes when switching to USD and allows a manual check without closing the draft", async () => {
  mock.preview.mockResolvedValue(imagePreview(false));
  await renderPricing("first", false);
  await renderPricing("second", false);
  expect(mock.preview).toHaveBeenCalledTimes(1);
  await renderPricing("second");
  expect(mock.preview).toHaveBeenCalledTimes(2);
  const check = [...container.querySelectorAll("button")].find(button => button.textContent === "Check again");
  expect(check).toBeTruthy();
  mock.preview.mockResolvedValue(imagePreview(true));
  await act(async () => check!.click());
  await act(async () => vi.advanceTimersByTimeAsync(200));
  expect(mock.preview).toHaveBeenCalledTimes(3);
  expect(container.textContent).toContain("Default rates verified");
  expect(container.textContent).not.toContain("Check again");
});

it("keeps priced grants opt-in and explains unavailable USD file and container access", async () => {
  const entry = { app: "codex", binding: "a".repeat(64), routes: [] };
  const row = { available: true, selected: false, needsReconfirm: false };
  const data = reply([
    { ...row, operation: search, usdAvailable: true, codexBilling: [{ ...entry, status: "ready", boundedDefaults: true }] },
    { ...row, operation: "tool.file_search", usdAvailable: false, codexBilling: [{ ...entry, status: "price", storeScope: "c".repeat(32) }] },
    { ...row, operation: "tool.code_execution", usdAvailable: false, codexBilling: [{ ...entry, status: "container" }] },
  ]);
  const input = { expectedConfigRevision: 7, subject: data.subject, grantCapabilityEdits: {} };
  mock.preview.mockResolvedValue(parseGrantPreview(data, "share", input));
  await act(async () => root.render(<Fixture usd />));
  await act(async () => vi.advanceTimersByTimeAsync(200));
  const switches = [...container.querySelectorAll<HTMLButtonElement>('button[role="switch"]')];
  expect(switches.map(s => s.disabled)).toEqual([false, true, true]);
  expect(switches[0].getAttribute("aria-checked")).toBe("false");
  await act(async () => switches[0].click());
  expect(switches[0].getAttribute("aria-checked")).toBe("true");
  expect(container.textContent).toContain("Default rates verified");
  expect(container.textContent).toContain("authorize an existing index");
  expect(container.textContent).toContain("container billing period");
  expect(container.textContent).not.toContain("Check again");
  expect(container.querySelector("details")?.open).toBe(false);
  expect(container.textContent).toContain("c".repeat(32));
  data.rows[1].codexBilling![0].storeScope = "bad";
  expect(() => parseGrantPreview(data, "share", input)).toThrow();
});
