import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ManagedAuthAccount, BuddyCheckinView } from "@/lib/api/auth";
import { BuddyCheckinControl } from "./BuddyCheckinControl";

const mocks = vi.hoisted(() => ({ get: vi.fn(), set: vi.fn(), run: vi.fn(), activities: vi.fn() }));
vi.mock("@/lib/runtime", () => ({ invokeCommand: mocks.activities }));
vi.mock("@/lib/api/auth", () => ({ authGetCheckin: mocks.get, authSetCheckinPolicy: mocks.set, authCheckin: mocks.run }));

const a = { id: "account-cn", provider: "workbuddy_oauth", authIdentityGeneration: 3, buddy: { site: "cn" } } as ManagedAuthAccount;
const initial: BuddyCheckinView = { supported: true, reason: null, enabled: false, time: "09:00", timezone: "Asia/Shanghai", revision: 0,
  todayCheckedIn: false, pending: false, lastResult: null, nextRetryAt: null, quotaPending: false };
let container: HTMLDivElement;
let root: Root;
let client: QueryClient;
async function settle() { await act(async () => { await new Promise((r) => setTimeout(r, 0)); }); }
async function mount(editable = true, account = a, expand = true) {
  await act(async () => root.render(<QueryClientProvider client={client}>
    <BuddyCheckinControl key={`${account.id}:${account.authIdentityGeneration}`} account={account} editable={editable} />
    {editable ? <BuddyCheckinControl account={account} /> : null}
  </QueryClientProvider>));
  await settle(); await settle();
  const ops = container.querySelector<HTMLButtonElement>("#bundle-card-account-ops");
  if (expand && ops?.getAttribute("aria-expanded") === "false") await act(async () => ops.click());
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
  it.each([
    ["workbuddy_oauth", "cn", "Asia/Shanghai"],
    ["workbuddy_oauth", "intl", "Asia/Tokyo"],
    ["codebuddy_oauth", "intl", "America/New_York"],
  ] as const)("keeps the configured time and shows the server's exact next run for %s %s", async (provider, site, timezone) => {
    const nextScheduledAt = Date.parse("2099-01-15T01:07:43Z");
    const format = (at: number) => new Intl.DateTimeFormat(i18n.language, {
      timeZone: timezone, hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
    }).format(at);
    const time = format(nextScheduledAt - 463_000).slice(0, 5);
    mocks.get.mockResolvedValue({
      ...initial, enabled: true, effectiveEnabled: true, automaticSupported: true,
      bound: true, international: site === "intl", timezone, time, nextScheduledAt,
    });
    await mount(true, { ...a, provider, buddy: { site, checkinSupported: true } });
    const input = container.querySelector<HTMLInputElement>('input[type="time"]')!;
    expect(input.value).toBe(time);
    expect(document.getElementById(input.getAttribute("aria-describedby")!)?.textContent)
      .toBe(i18n.t("workBuddyCheckin.delay"));
    expect(container.textContent).toContain(format(nextScheduledAt));
    expect(mocks.set).not.toHaveBeenCalled();
    expect(mocks.run).not.toHaveBeenCalled();
  });
  it("omits check-in history while keeping today’s result and the saved schedule", async () => {
    mocks.get.mockResolvedValue({
      ...initial, todayCheckedIn: true, enabled: true, effectiveEnabled: true,
      nextScheduledAt: Date.now() + 86_400_000, lastConfirmedAt: Date.now(),
      history: [{ atMs: Date.now() - 86_400_000, status: "success", message: "checked_in",
        receipt: { source: "submit", credit: 12345, streakDays: 3 } }],
    });
    await mount();
    const editor = container.querySelector("[data-account-checkin]")!;
    expect(editor.querySelector("details, summary")).toBeNull();
    expect(editor.textContent).not.toContain("12345");
    expect(editor.textContent).toContain(i18n.t("workBuddyCheckin.status.checked"));
    expect(editor.textContent).toContain(i18n.t("workBuddyCheckin.next", { time: "" }).trim());
    expect(editor.textContent).not.toContain(i18n.t("workBuddyCheckin.save"));
    expect(mocks.activities).not.toHaveBeenCalled();
  });
  it("only reads the bound domestic activity cache after expanding account operations", async () => {
    mocks.get.mockResolvedValue({ ...initial, bound: true });
    mocks.activities.mockRejectedValue(new Error("offline"));
    await mount(true, a, false);
    expect(mocks.activities).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>("#bundle-card-account-ops")!.click());
    await settle();
    expect(mocks.activities).toHaveBeenCalledTimes(1);
    expect(mocks.activities).toHaveBeenCalledWith("auth_get_activities",
      { accountId: a.id, authIdentityGeneration: 3 }, expect.anything());
    expect(container.textContent).toContain(i18n.t("buddyOps.loadError"));
    expect(container.querySelector('input[type="time"]')).not.toBeNull();
    expect(mocks.run).not.toHaveBeenCalled();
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
    let complete!: (value: BuddyCheckinView) => void;
    mocks.set.mockReturnValueOnce(new Promise<BuddyCheckinView>((resolve) => { complete = resolve; }));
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
      client.setQueryData(["account-checkin", a.id, 3, a.provider], {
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
      client.setQueryData(["account-checkin", a.id, 3, a.provider], { ...initial, revision: 1, time: "11:30" });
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

it.each([
  { bound: false, reason: null, hint: "workBuddyCheckin.pausedBinding" },
  { bound: true, reason: "status_unavailable", hint: "intlCheckin.unavailable" },
  { bound: true, reason: "verification_required", hint: "buddyOps.restricted" },
] as const)("blocks an unverified CodeBuddy schedule and explains the next step ($hint)", async ({ bound, reason, hint }) => {
  mocks.get.mockResolvedValue({ ...initial, international: true, bound, timezone: "", automaticSupported: false, lastErrorCode: reason });
  await mount(true, { ...a, provider: "codebuddy_oauth", buddy: { site: "intl", checkinSupported: true } });
  expect(container.textContent).toContain(i18n.t(hint));
  expect(container.querySelector<HTMLButtonElement>('[role="switch"]')?.disabled).toBe(true);
  const buttons = Array.from(container.querySelectorAll("button"));
  expect(buttons.find(b => b.textContent === i18n.t("workBuddyCheckin.now"))!.disabled).toBe(!bound);
  expect(buttons.find(b => b.textContent === i18n.t("buddyOps.checkStatus"))).toBeUndefined();
  expect(mocks.set).not.toHaveBeenCalled();
  expect(mocks.run).not.toHaveBeenCalled();
  expect(mocks.activities).not.toHaveBeenCalled();
});

it("allows an international status query without scheduling or showing domestic tasks", async () => {
  const intl = { ...initial, international: true, bound: true, automaticSupported: false, timezone: "" };
  mocks.get.mockResolvedValue(intl);
  mocks.run.mockResolvedValue({ ...intl, automaticSupported: true, timezone: "UTC" });
  await mount(true, { ...a, buddy: { ...a.buddy!, site: "intl" } });
  const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === i18n.t("buddyOps.checkStatus"))!;
  expect(container.querySelector<HTMLButtonElement>('[role="switch"]')!.disabled).toBe(true);
  expect(container.textContent).not.toContain(i18n.t("buddyOps.title"));
  expect(mocks.activities).not.toHaveBeenCalled();
  await act(async () => button.click());
  await settle();
  expect(mocks.run).toHaveBeenCalledWith(a.id, 3, true);
  expect(mocks.set).not.toHaveBeenCalled();
  expect(container.querySelector<HTMLButtonElement>('[role="switch"]')!.disabled).toBe(false);
  expect(container.textContent).toContain("UTC");
});

it("keeps the current international receipt with zero awards without showing earlier receipts", async () => {
  mocks.get.mockResolvedValue({ ...initial, international: true, bound: true, timezone: "UTC", todayCheckedIn: true,
    lastResult: { status: "success", atMs: Date.now(), message: "ok", receipt: { source: "submit", credit: 0, streakDays: 0 } },
    history: [{ status: "success", atMs: Date.now() - 86_400_000, message: "ok",
      receipt: { source: "submit", credit: 76543, streakDays: 2 } }] });
  await mount(true, { ...a, buddy: { ...a.buddy!, site: "intl" } });
  expect(container.textContent).toContain(i18n.t("buddyOps.checkinStreak") + " 0");
  expect(container.textContent).toContain("0 credits");
  expect(container.textContent).not.toContain("76543");
  expect(mocks.activities).not.toHaveBeenCalled();
});

it.each(["", "invalid/zone"])("keeps an undated international confirmation distinct from today (%s)", async (timezone) => {
  const intl = { ...initial, international: true, bound: true, automaticSupported: false, timezone };
  mocks.get.mockResolvedValue({ ...intl, lastConfirmedAt: Date.now(), lastAttemptAt: Date.now(),
    lastResult: { status: "already", atMs: Date.now(), message: "already_checked_in",
      receipt: { source: "status", streakDays: 2 } } });
  mocks.run.mockResolvedValue({ ...intl, timezone: "UTC", automaticSupported: true,
    lastResult: { status: "unconfirmed", atMs: Date.now(), message: "not_checked_in" } });
  await mount(true, { ...a, buddy: { site: "intl" } });
  const buttons = Array.from(container.querySelectorAll("button"));
  const run = buttons.find(b => b.textContent === i18n.t("workBuddyCheckin.now"))!;
  const check = buttons.find(b => b.textContent === i18n.t("buddyOps.checkStatus"))!;
  expect(container.textContent).toContain(i18n.t("workBuddyCheckin.status.undated"));
  expect(container.textContent).not.toContain(i18n.t("workBuddyCheckin.status.checked"));
  expect(container.textContent).not.toContain(i18n.t("buddyOps.checkinStreak"));
  expect(run.disabled).toBe(true);
  expect(check.disabled).toBe(false);
  await act(async () => check.click());
  await settle();
  expect(mocks.run).toHaveBeenCalledExactlyOnceWith(a.id, 3, true);
  expect(run.disabled).toBe(false);
  expect(container.textContent).not.toContain(i18n.t("workBuddyCheckin.status.undated"));
});

it("only allows a status check for a pending international submission after the retry delay", async () => {
  mocks.get.mockResolvedValue({ ...initial, international: true, bound: true, pending: true, timezone: "UTC",
    nextRetryAt: Date.now() - 1000, lastResult: { status: "unknown", atMs: Date.now(), message: "awaiting_confirmation" } });
  await mount(true, { ...a, buddy: { site: "intl" } });
  const buttons = Array.from(container.querySelectorAll("button"));
  expect(container.textContent).toContain(i18n.t("workBuddyCheckin.status.pending"));
  expect(buttons.find(b => b.textContent === i18n.t("workBuddyCheckin.now"))!.disabled).toBe(true);
  expect(buttons.find(b => b.textContent === i18n.t("buddyOps.checkStatus"))!.disabled).toBe(false);
});
