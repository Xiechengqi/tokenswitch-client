import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { WorkBuddyActivities } from "./WorkBuddyActivities";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@/lib/runtime", () => ({ invokeCommand: invoke }));

it("only reads cached state until an administrator confirms a specific single draw", async () => {
  const container = document.createElement("div");
  const root = createRoot(container);
  const client = new QueryClient();
  const account = { id: "fixture", authIdentityGeneration: 4 } as ManagedAuthAccount;
  const choice = { action: "draw", target: "growth" };
  const data = {
    version: 7, revision: 3, bound: true, history: [], choices: [choice], retryAt: 0,
    policy: { daily: false, collect: false, repeat: false, makeup: false, keepCards: 0, draws: 0, keepChances: 0 },
    snapshot: { at: Date.now(), missing: ["streak"], locations: [], tasks: [], eventTasks: [], tiers: [], days: [], chances: 2 },
  };
  invoke.mockResolvedValue(data);
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const wait = () => act(async () => { await new Promise((r) => setTimeout(r, 10)); });
  const click = async (label: string) => {
    const button = Array.from(container.querySelectorAll("button")).find((b) => b.textContent === label)!;
    await act(async () => button.click());
    await wait();
  };
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><WorkBuddyActivities account={account} /></QueryClientProvider>));
    expect(invoke).not.toHaveBeenCalled();
    await act(async () => { container.querySelector("details")!.open = true; });
    await wait();
    await wait();
    expect(invoke).toHaveBeenCalledWith("auth_get_activities", { accountId: "fixture", authIdentityGeneration: 4 }, expect.anything());
    expect(container.textContent).toContain(i18n.t("buddyOps.partial"));
    await click(i18n.t("buddyOps.draw") + " · growth");
    expect(invoke).toHaveBeenCalledTimes(1);
    await click(i18n.t("buddyOps.cancel"));
    expect(invoke).toHaveBeenCalledTimes(1);
    await click(i18n.t("buddyOps.draw") + " · growth");
    await click(i18n.t("buddyOps.confirm"));
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith("auth_run_activity", {
      accountId: "fixture", authIdentityGeneration: 4, revision: 3, version: 7, choice, operationId: expect.stringMatching(/^[0-9a-f-]{36}$/),
    });
  } finally { await act(async () => root.unmount()); client.clear(); }
});
