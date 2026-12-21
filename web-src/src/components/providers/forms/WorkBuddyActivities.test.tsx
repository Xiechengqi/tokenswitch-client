import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { WorkBuddyActivities } from "./WorkBuddyActivities";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@/lib/runtime", () => ({ invokeCommand: invoke }));

const account = { id: "fixture", authIdentityGeneration: 4 } as ManagedAuthAccount;
const scope = { accountId: account.id, authIdentityGeneration: account.authIdentityGeneration };
const choice = { action: "draw", target: "growth" };
const data = {
  version: 7, revision: 3, bound: true, history: [], choices: [choice], retryAt: 0,
  policy: {
    daily: false, collect: false, repeat: false, makeup: false, keepCards: 0, draws: 0, keepChances: 0,
    accept: [], claim: [], eventTasks: [], tiers: [], event: null, eventDraws: 0, keepEventChances: 0, destination: null,
  },
  snapshot: {
    at: Date.now(), missing: ["streak"], locations: [], eventTasks: [], tiers: [], days: [], chances: 2,
    tasks: [{ code: "chat_5", title: "Chat", state: "accepted", current: 0, target: 5, reviewed: true }],
    buddy: false, canAdopt: false, energy: 0, cards: null, streak: null, event: null,
  },
};
let container: HTMLDivElement;
let root: Root;
let client: QueryClient;
const tr = (name: string) => i18n.t("buddyOps." + name);
const settle = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });
const button = (label: string) => Array.from(container.querySelectorAll("button")).find((b) => b.textContent === label);
const card = (key: string) => Array.from(container.querySelectorAll<HTMLButtonElement>("button[aria-expanded]"))
  .find((b) => b.textContent?.startsWith(tr(key)))!;
async function click(el: HTMLButtonElement) {
  await act(async () => el.click());
  await settle();
}
async function mount(fixture: object = data) {
  invoke.mockResolvedValue(fixture);
  await act(async () => root.render(<QueryClientProvider client={client}>
    <WorkBuddyActivities account={account} />
  </QueryClientProvider>));
  await settle();
  await settle();
}
beforeEach(() => {
  invoke.mockReset();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  client = new QueryClient();
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
});

it("shows five independent cards with zero, missing and inactive states before an explicit sync", async () => {
  await mount();
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenCalledWith("auth_get_activities", scope, expect.anything());
  expect(container.querySelectorAll('button[aria-expanded="false"]')).toHaveLength(5);
  expect(container.textContent).toContain(tr("partial"));
  expect(card("tasks").textContent).toContain(tr("energy") + " 0");
  expect(card("travel").textContent).toContain(tr("notAdopted"));
  expect(card("streakTitle").textContent).toContain(tr("unknown"));
  expect(card("event").textContent).toContain(tr("noEvent"));
  expect(button(tr("save"))).toBeUndefined();
  expect(button(tr("disable"))).toBeUndefined();
  await click(card("tasks"));
  await click(card("travel"));
  expect(card("tasks").getAttribute("aria-expanded")).toBe("true");
  expect(container.textContent).toContain(tr("adopt"));
  expect(container.textContent).not.toContain(tr("autoAdopt"));
  expect(container.textContent).not.toContain(tr("dailyAuto"));
  expect(container.querySelector("input[type=checkbox]")).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(1);
  await click(button(tr("refresh"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_refresh_activities", { ...scope, event: true });
});

const adoptionChoice = { action: "adopt", target: "first_buddy" };
const adoptionFixture = {
  ...data, adoptionStatus: "ready", choices: [adoptionChoice],
  policy: { ...data.policy, autoAdopt: false },
  snapshot: { ...data.snapshot, canAdopt: true, locations: [[8, "Park"]],
    tasks: [{ ...data.snapshot.tasks[0], code: "first_buddy", title: "Buddy", state: "completed" }] },
};
const adoptionSwitch = () => container.querySelector<HTMLButtonElement>('[role="switch"]')!;

it("keeps prior consent unchecked on upgrade and saves a local confirmation without applying", async () => {
  const policy = { ...adoptionFixture.policy, autoAdopt: true, adoptionAgreementConfirmed: false, destination: 8, collect: true };
  const fixture = { ...adoptionFixture, policy, adoptionStatus: "confirmationRequired", choices: [],
    snapshot: { ...adoptionFixture.snapshot, canAdopt: null,
      tasks: [{ ...adoptionFixture.snapshot.tasks[0], state: "not_accepted" }] } };
  await mount(fixture);
  expect(card("travel").textContent).toContain(tr("adoptionConfirm"));
  await click(card("travel"));
  const confirmation = () => container.querySelector<HTMLButtonElement>('[role="checkbox"]')!;
  expect(adoptionSwitch().getAttribute("aria-checked")).toBe("true");
  expect(confirmation().getAttribute("aria-checked")).toBe("false");
  expect(confirmation().getAttribute("aria-label")).toBe(tr("adoptionConfirmed"));
  expect(container.textContent).toContain(tr("adoptionConfirmHint"));
  expect(button(tr("adoptNow"))).toBeUndefined();
  await click(confirmation());
  expect(invoke).toHaveBeenCalledTimes(1);
  const confirmed = { ...policy, adoptionAgreementConfirmed: true };
  invoke.mockResolvedValue({ ...fixture, revision: 4, policy: confirmed, adoptionStatus: "canAttempt", choices: [adoptionChoice] });
  await click(button(tr("save"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_set_activity_policy", { ...scope, revision: 3, policy: confirmed });
  expect(card("travel").textContent).toContain(tr("adoptionAttemptScheduled"));
  expect(button(tr("adoptNow"))?.disabled).toBe(false);
  await click(adoptionSwitch());
  expect(confirmation().getAttribute("aria-checked")).toBe("false");
  await click(button(tr("save"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_set_activity_policy", { ...scope, revision: 4, policy: { ...policy, autoAdopt: false } });
  expect(invoke).toHaveBeenCalledTimes(3);
});

it("does not offer a local confirmation when WorkBuddy requires official consent", async () => {
  const policy = { ...adoptionFixture.policy, autoAdopt: true, adoptionAgreementConfirmed: false };
  await mount({ ...adoptionFixture, policy, adoptionStatus: "agreementRequired", choices: [] });
  await click(card("travel"));
  expect(container.textContent).toContain(tr("adoptionAgreementHint"));
  expect(container.querySelector('[role="checkbox"]')).toBeNull();
  expect(button(tr("adoptNow"))).toBeUndefined();
  expect(invoke).toHaveBeenCalledTimes(1);
});

it("saves one-time adoption separately from trips, keeps the destination and can clear it", async () => {
  const policy = { ...adoptionFixture.policy, destination: 8, collect: true, repeat: true };
  await mount({ ...adoptionFixture, policy });
  await click(card("travel"));
  expect(card("travel").textContent).toContain(tr("adoptionReady"));
  expect(container.textContent).toContain(tr("autoAdoptHint"));
  expect(adoptionSwitch().getAttribute("aria-checked")).toBe("false");
  await click(adoptionSwitch());
  expect(adoptionSwitch().getAttribute("aria-checked")).toBe("true");
  expect(button(tr("adoptNow"))?.disabled).toBe(true);
  expect(invoke).toHaveBeenCalledTimes(1);
  const updated = { ...policy, autoAdopt: true };
  invoke.mockResolvedValue({ ...adoptionFixture, revision: 4, policy: updated });
  await click(button(tr("save"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_set_activity_policy", { ...scope, revision: 3, policy: updated });
  expect(card("travel").textContent).toContain(tr("adoptionScheduled"));
  await click(button(tr("disable"))!);
  expect(adoptionSwitch().getAttribute("aria-checked")).toBe("false");
  await click(button(tr("save"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_set_activity_policy", { ...scope, revision: 4, policy: adoptionFixture.policy });
});

it("shows the reason for waiting and removes the one-time option after adoption", async () => {
  const enabled = { ...adoptionFixture.policy, autoAdopt: true };
  const fixture = { ...adoptionFixture, policy: enabled, choices: [] };
  await mount(fixture);
  await click(card("travel"));
  expect(card("travel").textContent).toContain(tr("auto"));
  const update = async (fields: object) => {
    await act(async () => { client.setQueryData(["workbuddy-activities", scope], { ...fixture, ...fields }); });
    await settle();
  };
  for (const [adoptionStatus, summary] of [
    ["taskRequired", "adoptionTask"], ["agreementRequired", "adoptionAgreement"],
    ["eligibilityRequired", "adoptionEligibility"], ["unknown", "adoptionUnknown"],
    ["rejected", "adoptionRejected"], ["pending", "adoptionPending"],
  ]) {
    await update({ adoptionStatus });
    expect(card("travel").textContent).toContain(tr(summary));
    expect(button(tr("adoptNow"))).toBeUndefined();
  }
  expect(container.textContent).toContain(tr("adoptionPendingHint"));
  await update({ adoptionStatus: "adopted", policy: adoptionFixture.policy, revision: 4,
    snapshot: { ...fixture.snapshot, buddy: true, travel: "traveling" } });
  expect(card("travel").textContent).toContain(tr("adopted") + " · " + tr("traveling"));
  expect(container.textContent).not.toContain(tr("autoAdopt"));
  expect(container.textContent).toContain(tr("departAuto"));
  expect(button(tr("disable"))).toBeUndefined();
  expect(invoke).toHaveBeenCalledTimes(1);
});

it("retains manual adoption with explicit confirmation and no generic first task action", async () => {
  await mount(adoptionFixture);
  await click(card("tasks"));
  expect(container.querySelector('[role="checkbox"]')).toBeNull();
  expect(button(tr("adoptNow"))).toBeUndefined();
  await click(card("travel"));
  await click(button(tr("adoptNow"))!);
  expect(invoke).toHaveBeenCalledTimes(1);
  await click(button(tr("confirm"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_run_activity",
    expect.objectContaining({ ...scope, choice: adoptionChoice, revision: 3, version: 7 }));
});

it("keeps one revision and saves one complete policy across collapsed cards", async () => {
  await mount();
  await click(card("tasks"));
  await click(container.querySelector<HTMLButtonElement>('[role="checkbox"]')!);
  await click(card("tasks"));
  await click(card("streakTitle"));
  expect(container.textContent).toContain(tr("dailyAuto"));
  await click(container.querySelector<HTMLButtonElement>('[role="switch"]')!);
  await click(card("draw"));
  expect(button(tr("drawOnce"))?.disabled).toBe(true);
  expect(invoke).toHaveBeenCalledTimes(1);
  const policy = { ...data.policy, daily: true, accept: ["chat_5"] };
  invoke.mockResolvedValue({ ...data, revision: 4, policy });
  await click(button(tr("save"))!);
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(invoke).toHaveBeenLastCalledWith("auth_set_activity_policy", { ...scope, revision: 3, policy });
  expect(button(tr("save"))).toBeUndefined();
  expect(button(tr("drawOnce"))?.disabled).toBe(false);
  await click(button(tr("disable"))!);
  expect(invoke).toHaveBeenCalledTimes(2);
  await click(button(tr("cancel"))!);
  expect(container.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("true");
});

it("only reads cached state until an administrator confirms a specific single draw", async () => {
  await mount();
  expect(button(tr("drawOnce"))).toBeUndefined();
  await click(card("draw"));
  await click(button(tr("drawOnce"))!);
  expect(invoke).toHaveBeenCalledTimes(1);
  await click(button(tr("cancel"))!);
  expect(invoke).toHaveBeenCalledTimes(1);
  await click(button(tr("drawOnce"))!);
  await click(button(tr("confirm"))!);
  expect(invoke).toHaveBeenCalledTimes(2);
  expect(invoke).toHaveBeenLastCalledWith("auth_run_activity", {
    ...scope, revision: 3, version: 7, choice, operationId: expect.stringMatching(/^[0-9a-f-]{36}$/),
  });
});

it("invalidates an open confirmation on a policy change and dismisses it when closing its card", async () => {
  await mount();
  await click(card("draw"));
  await click(button(tr("drawOnce"))!);
  await act(async () => { client.setQueryData(["workbuddy-activities", scope], { ...data, revision: 4 }); });
  await settle();
  expect(container.textContent).toContain(tr("changed"));
  expect(button(tr("confirm"))?.disabled).toBe(true);
  await click(card("draw"));
  await click(card("draw"));
  expect(button(tr("confirm"))).toBeUndefined();
  expect(invoke).toHaveBeenCalledTimes(1);
});

it("keeps activity receipts separate from check-in and leaves unsynced values unknown", async () => {
  await mount({ ...data, snapshot: { ...data.snapshot, at: 0, tasks: [], chances: null },
    history: [{ ...choice, id: "op", at: Date.now(), automatic: false, outcome: "pending", reason: "uncertain" }] });
  expect(card("tasks").textContent).toContain(tr("notSynced"));
  expect(card("draw").textContent).toContain(tr("notSynced"));
  expect(container.querySelector("summary")?.textContent).toContain(tr("history"));
  expect(container.textContent).toContain(tr("pending"));
  expect(invoke).toHaveBeenCalledTimes(1);
});

it("preserves unsaved changes on sync failure and blocks saving a superseded revision", async () => {
  await mount();
  await click(card("travel"));
  const collect = () => container.querySelector<HTMLButtonElement>('[role="switch"]')!;
  await click(collect());
  invoke.mockRejectedValueOnce(new Error("offline"));
  await click(button(tr("refresh"))!);
  await settle();
  expect(collect().getAttribute("aria-checked")).toBe("true");
  expect(button(tr("save"))?.disabled).toBe(false);
  await act(async () => { client.setQueryData(["workbuddy-activities", scope], { ...data, revision: 4 }); });
  await settle();
  expect(button(tr("save"))?.disabled).toBe(true);
  await click(button(tr("cancel"))!);
  expect(collect().getAttribute("aria-checked")).toBe("false");
  expect(invoke.mock.calls.some(([name]) => name === "auth_set_activity_policy")).toBe(false);
});

it("distinguishes a calendar-only snapshot from a verified zero task count", async () => {
  const snapshot = { ...data.snapshot, missing: [], streak: 0, cards: 0, tasks: [], energy: null, chances: null };
  await mount({ ...data, snapshot });
  expect(card("tasks").textContent).toContain(tr("unknown"));
  expect(card("draw").textContent).toContain(tr("unknown"));
  expect(card("streakTitle").textContent).toContain(tr("cards") + " 0");
  await act(async () => {
    client.setQueryData(["workbuddy-activities", scope], { ...data, snapshot: { ...snapshot, energy: 0, chances: 0 } });
  });
  await settle();
  expect(card("tasks").textContent).toContain(i18n.t("buddyOps.taskCount", { amount: 0 }));
  expect(card("draw").textContent).toContain(i18n.t("buddyOps.remaining", { amount: 0 }));
});

it("shows each manual action only under its own module and keeps the server target", async () => {
  const choices = [
    { action: "claim", target: "chat_5" }, { action: "depart", target: "7" },
    { action: "redeem", target: "7d" }, { action: "eventDraw", target: "festival" },
  ];
  await mount({ ...data, choices, snapshot: {
    ...data.snapshot, locations: [[7, "Island"]], event: "festival", eventChances: 1, buddy: true,
    tasks: [{ ...data.snapshot.tasks[0], current: 5, state: "completed" }],
  } });
  for (const [key, label] of [
    ["tasks", tr("claim") + " · Chat"],
    ["streakTitle", tr("redeem") + " · 7d"],
    ["event", tr("eventDraw") + " · festival"],
  ]) {
    expect(button(label)).toBeUndefined();
    await click(card(key));
    expect(button(label)).toBeDefined();
    expect(button(tr("depart") + " · Island")).toBeUndefined();
    await click(card(key));
  }
  await click(card("travel"));
  await click(button(tr("depart") + " · Island")!);
  expect(invoke).toHaveBeenCalledTimes(1);
  await click(button(tr("confirm"))!);
  expect(invoke).toHaveBeenLastCalledWith("auth_run_activity",
    expect.objectContaining({ ...scope, choice: choices[1], revision: 3, version: 7 }));
});
