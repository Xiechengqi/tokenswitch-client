import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ManagedAuthAccount, WorkBuddyCheckinView } from "@/lib/api/auth";
import { WorkBuddyCheckinControl } from "./WorkBuddyCheckinControl";

const mocks = vi.hoisted(() => ({ get: vi.fn(), set: vi.fn(), run: vi.fn() }));
vi.mock("@/lib/api/auth", () => ({ authGetCheckin: mocks.get, authSetCheckinPolicy: mocks.set, authCheckin: mocks.run }));

const a = { id: "account-cn", provider: "workbuddy_oauth", authIdentityGeneration: 3, buddy: { site: "cn" } } as ManagedAuthAccount;
const initial: WorkBuddyCheckinView = { supported: true, reason: null, enabled: false, time: "09:00", timezone: "Asia/Shanghai", revision: 0,
  todayCheckedIn: false, pending: false, lastResult: null, nextRetryAt: null, quotaPending: false };
let container: HTMLDivElement;
let root: Root;
let client: QueryClient;
async function settle() { await act(async () => { await new Promise((r) => setTimeout(r, 0)); }); }
async function mount(editable = true, account = a) {
  await act(async () => root.render(<QueryClientProvider client={client}>
    <WorkBuddyCheckinControl key={`${account.id}:${account.authIdentityGeneration}`} account={account} editable={editable} />
    {editable ? <WorkBuddyCheckinControl account={account} /> : null}
  </QueryClientProvider>));
  await settle(); await settle();
  const ops = container.querySelector<HTMLButtonElement>("#bundle-card-account-ops");
  if (ops?.getAttribute("aria-expanded") === "false") await act(async () => ops.click());
}
beforeEach(() => {
  vi.resetAllMocks(); mocks.get.mockResolvedValue(initial);
  mocks.set.mockImplementation(async (_id, _gen, revision, enabled, time) => ({ ...initial, revision: revision + 1, enabled, time }));
  mocks.run.mockResolvedValue({ ...initial, todayCheckedIn: true, lastResult: { status: "success", atMs: Date.now(), message: "checked_in" } });
  container = document.createElement("div"); document.body.appendChild(container); root = createRoot(container);
  client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
});
afterEach(async () => { await act(async () => root.unmount()); client.clear(); container.remove(); });

describe("WorkBuddy account check-in", () => {
  it("loads cached state once for both views without signing in or opting in", async () => {
    await mount();
    expect(mocks.get).toHaveBeenCalledTimes(1); expect(mocks.get).toHaveBeenCalledWith(a.id, 3, expect.any(AbortSignal));
    expect(mocks.run).not.toHaveBeenCalled(); expect(mocks.set).not.toHaveBeenCalled();
    expect(container.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("false");
    expect(container.querySelector<HTMLInputElement>('input[type="time"]')?.value).toBe("09:00");
  });
  it("retries a failed status read inside the account operations card without writing a policy", async () => {
    mocks.get.mockRejectedValueOnce(new Error("unavailable"));
    await mount();
    const panel = container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
    const content = document.getElementById(panel.getAttribute("aria-controls")!)!;
    expect(content.textContent).toContain(i18n.t("workBuddyCheckin.loadError"));
    expect(content.querySelector('[role="switch"]')).toBeNull();
    const retry = content.querySelector("button")!;
    expect(retry.textContent).toBe(i18n.t("workBuddyCheckin.reload"));
    await act(async () => retry.click());
    await settle();
    expect(mocks.get).toHaveBeenCalledTimes(2);
    expect(content.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("false");
    expect(mocks.set).not.toHaveBeenCalled();
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("saves an explicit opt-in with identity generation and policy revision", async () => {
    await mount();
    await act(async () => (container.querySelector('[role="switch"]') as HTMLButtonElement).click()); await settle();
    expect(mocks.set).toHaveBeenCalledWith(a.id, 3, 0, true, "09:00");
    expect(container.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("true");
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("keeps the unsaved time and pending policy locked when the account operations card is reopened", async () => {
    let complete!: (value: WorkBuddyCheckinView) => void;
    mocks.set.mockReturnValueOnce(new Promise<WorkBuddyCheckinView>((resolve) => { complete = resolve; }));
    await mount();
    const panel = container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!;
    const toggle = () => container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    const time = () => container.querySelector<HTMLInputElement>('input[type="time"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(time(), "10:15");
      time().dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => panel.click());
    await act(async () => panel.click());
    expect(time().value).toBe("10:15");
    await act(async () => toggle().click());
    await settle();
    await act(async () => panel.click());
    await act(async () => panel.click());
    expect(toggle().disabled).toBe(true);
    await act(async () => toggle().click());
    expect(mocks.set).toHaveBeenCalledTimes(1);
    expect(mocks.set).toHaveBeenCalledWith(a.id, 3, 0, true, "10:15");
    await act(async () => complete({ ...initial, enabled: true, revision: 1, time: "10:15" }));
    await settle();
    expect(toggle().disabled).toBe(false);
    expect(toggle().getAttribute("aria-checked")).toBe("true");
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("distinguishes a paused authorization and exhausted budget from a disabled policy", async () => {
    mocks.get.mockResolvedValue({ ...initial, enabled: true, effectiveEnabled: false, pauseReason: "needs_relogin",
      reason: "needs_relogin", lastAttemptAt: Date.now(), attemptsToday: 6, lastErrorCode: "authentication_required" });
    await mount();
    expect(container.textContent).toContain(i18n.t("workBuddyCheckin.pausedAuth"));
    expect(container.textContent).toContain(i18n.t("workBuddyCheckin.exhausted"));
    expect(container.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("true");
    const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("workBuddyCheckin.now"))!;
    expect(button.disabled).toBe(true);
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("refreshes the account list without refreshing catalogs when a worker pauses the schedule", async () => {
    await mount();
    const invalidated = vi.spyOn(client, "invalidateQueries");
    await act(async () => {
      client.setQueryData(["account-checkin", a.id, 3], {
        ...initial, enabled: true, effectiveEnabled: false, reason: "needs_relogin",
      });
    });
    await settle();
    expect(invalidated).toHaveBeenCalledWith({ queryKey: ["managed-auth-accounts"], exact: true });
    expect(invalidated).not.toHaveBeenCalledWith({ queryKey: ["managed-auth-accounts"] });
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("does not overwrite a concurrent policy edit after an automatic status refresh", async () => {
    await mount();
    const time = container.querySelector<HTMLInputElement>('input[type="time"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(time, "10:15");
      time.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      client.setQueryData(["account-checkin", a.id, 3], { ...initial, revision: 1, time: "11:30" });
    });
    await settle();
    mocks.set.mockRejectedValueOnce(new Error("revision conflict"));
    const save = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("workBuddyCheckin.save"))!;
    await act(async () => save.click());
    await settle();
    expect(mocks.set).toHaveBeenCalledWith(a.id, 3, 0, false, "10:15");
    expect(container.textContent).toContain(i18n.t("workBuddyCheckin.actionError"));
  });
  it("manual completion updates both views and cannot immediately submit again", async () => {
    await mount();
    const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("workBuddyCheckin.now"))!;
    await act(async () => button.click()); await settle(); await settle();
    expect(mocks.run).toHaveBeenCalledTimes(1); expect(mocks.run).toHaveBeenCalledWith(a.id, 3);
    expect(button.disabled).toBe(true);
    expect(Array.from(container.querySelectorAll('[role="status"]')).every((p) => p.textContent?.includes(i18n.t("workBuddyCheckin.status.checked")))).toBe(true);
  });
  it("read-only and unsupported-site views have no check-in actions", async () => {
    await mount(false);
    expect(container.querySelector("button, input")).toBeNull();
    mocks.get.mockResolvedValue({ ...initial, supported: false, reason: "unsupported_site" });
    await mount(true, { ...a, id: "account-intl", buddy: { site: "intl" } });
    expect(container.querySelector("#bundle-card-account-ops")).not.toBeNull();
    expect(container.querySelector("button:not(#bundle-card-account-ops), input")).toBeNull();
    expect(container.textContent).toContain(i18n.t("workBuddyCheckin.unsupported"));
    expect(mocks.run).not.toHaveBeenCalled(); expect(mocks.set).not.toHaveBeenCalled();
  });
  it("honors a retry delay even when the previous failure was not an uncertain POST", async () => {
    mocks.get.mockResolvedValue({ ...initial, nextRetryAt: Date.now() + 3_600_000,
      lastResult: { status: "retryable_error", atMs: Date.now(), message: "rate_limited" } });
    await mount();
    const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("workBuddyCheckin.now"))!;
    expect(button.disabled).toBe(true); expect(mocks.run).not.toHaveBeenCalled();
  });
});

it("allows an international status query without scheduling or showing domestic tasks", async () => {
  const intl = { ...initial, international: true, bound: true, automaticSupported: false, timezone: "" };
  mocks.get.mockResolvedValue(intl);
  mocks.run.mockResolvedValue({ ...intl, automaticSupported: true, timezone: "UTC" });
  await mount(true, { ...a, buddy: { ...a.buddy!, site: "intl" } });
  const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("buddyOps.checkStatus"))!;
  expect(container.querySelector<HTMLButtonElement>('[role="switch"]')!.disabled).toBe(true);
  expect(container.textContent).not.toContain(i18n.t("buddyOps.title"));
  await act(async () => button.click());
  await settle();
  expect(mocks.run).toHaveBeenCalledWith(a.id, 3, true);
  expect(mocks.set).not.toHaveBeenCalled();
  expect(container.querySelector<HTMLButtonElement>('[role="switch"]')!.disabled).toBe(false);
  expect(container.textContent).toContain("UTC");
});
