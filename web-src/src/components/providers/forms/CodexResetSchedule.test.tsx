import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { CodexResetSchedule } from "./CodexResetSchedule";
import { CodexBankedResetPanel } from "./CodexBankedResetPanel";

const api = vi.hoisted(() => ({
  getPolicy: vi.fn(), setPolicy: vi.fn(),
  getCodexBankedResetStatus: vi.fn(), consumeCodexBankedReset: vi.fn(),
}));
vi.mock("@/lib/api", () => ({ codexBankedResetApi: api }));
vi.mock("./ResetBoundaryReconciliation", () => ({ ResetBoundaryReconciliation: () => null }));
vi.mock("@/lib/api/codexBankedReset", () => ({ codexBankedResetApi: api }));
const target = { providerId: "p", accountId: "a", expectedRevision: 5 };
const current = {
  accountId: "a", workspaceId: "w", identity: "scope", policyRevision: 2,
  leadMinutes: 3, mode: "disabled", providerEnabled: true,
  lastExecutionAtMs: null, lastStatus: null,
};
let root: Root;
let container: HTMLDivElement;
let client: QueryClient;
async function settle() {
  await act(async () => { await new Promise((r) => setTimeout(r, 10)); });
}
async function mount() {
  await act(async () => root.render(
    <QueryClientProvider client={client}>
      <CodexResetSchedule target={target} workspaceId="w" />
    </QueryClientProvider>,
  ));
  await settle();
}
function button(element: HTMLElement, key: string) {
  return Array.from(element.querySelectorAll("button")).find((el) => el.textContent === i18n.t(key))!;
}
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  client = new QueryClient();
  vi.resetAllMocks();
  api.getPolicy.mockResolvedValue(current);
  api.setPolicy.mockImplementation(async (_, policy, mode) => {
    const updated = { ...policy, mode, policyRevision: 3 };
    api.getPolicy.mockResolvedValue(updated);
    return updated;
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
});

describe("Banked Reset schedule", () => {
  it("shows the server default without writing and allows a durable opt-out", async () => {
    const defaults = { ...current, mode: "before_expiry", policyRevision: 0, nextExecutionAtMs: 1234 };
    api.getPolicy.mockResolvedValue(defaults);
    await mount();
    const toggle = container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    const input = container.querySelector<HTMLInputElement>('input[type="number"]')!;
    expect(input.value).toBe("3");
    expect(container.textContent).toContain(i18n.t("codexBankedReset.schedule.minutes"));
    expect(api.setPolicy).not.toHaveBeenCalled();
    await act(async () => toggle.click());
    await act(async () => button(container, "codexBankedReset.schedule.disableAll").click());
    await settle();
    expect(api.setPolicy).toHaveBeenCalledWith(target, defaults, "disabled", 3);
    expect(container.querySelector("input")).toBeNull();
    expect(api.consumeCodexBankedReset).not.toHaveBeenCalled();
  });

  it("requires confirmation before enabling and sends the exact policy shown", async () => {
    await mount();
    const toggle = container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await act(async () => toggle.click());
    expect(container.querySelector("input")?.value).toBe("3");
    await act(async () => button(container, "common.save").click());
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!;
    expect(dialog.textContent).toContain(i18n.t("codexBankedReset.schedule.confirm", { minutes: 3 }));
    expect(api.setPolicy).not.toHaveBeenCalled();
    await act(async () => button(dialog, "common.save").click());
    await settle();
    expect(api.setPolicy).toHaveBeenCalledWith(target, current, "before_expiry", 3);
  });

  it("closes manual confirmation when a scheduled reset changes the selected voucher", async () => {
    const status = (id: string) => ({
      workspaceId: "w", availableCount: 1, detailsAvailable: true,
      credits: [{ id, idAvailable: true, status: "available", title: id }],
    });
    api.getCodexBankedResetStatus.mockResolvedValue(status("first"));
    await act(async () => root.render(
      <QueryClientProvider client={client}>
        <CodexBankedResetPanel {...target} workspaceId="w" />
      </QueryClientProvider>,
    ));
    await settle();
    await act(async () => button(container, "codexBankedReset.useReset").click());
    expect(document.querySelector('[role="dialog"]')).toBeTruthy();
    api.getCodexBankedResetStatus.mockResolvedValue(status("second"));
    api.getPolicy.mockResolvedValue({ ...current, lastExecutionAtMs: 123, lastStatus: "confirmed" });
    await act(async () => { await client.invalidateQueries({ queryKey: ["codex_reset_policy"] }); });
    await settle();
    await settle();
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(api.getCodexBankedResetStatus).toHaveBeenCalledTimes(2);
    expect(api.consumeCodexBankedReset).not.toHaveBeenCalled();
  });

  it("can explicitly stop inherited share resets without enabling a timer", async () => {
    const legacy = { ...current, mode: "inherit_share", legacyShareEnabled: true };
    api.getPolicy.mockResolvedValue(legacy);
    await mount();
    expect(container.textContent).toContain(i18n.t("codexBankedReset.schedule.legacy"));
    await act(async () => button(container, "codexBankedReset.schedule.disableAll").click());
    await settle();
    expect(api.setPolicy).toHaveBeenCalledWith(target, legacy, "disabled", 3);
  });

  it("refuses stale workspaces and shows unresolved results", async () => {
    api.getPolicy.mockResolvedValue({ ...current, workspaceId: "other" });
    await mount();
    expect(container.querySelector('[role="switch"]')).toBeNull();
    expect(container.textContent).toContain(i18n.t("codexBankedReset.workspaceChanged"));
    api.getPolicy.mockResolvedValue({ ...current, needsReconcile: true });
    await act(async () => { await client.invalidateQueries(); });
    await settle();
    expect(container.textContent).toContain(i18n.t("codexBankedReset.needsReconcile"));
    expect(api.setPolicy).not.toHaveBeenCalled();
  });
});

