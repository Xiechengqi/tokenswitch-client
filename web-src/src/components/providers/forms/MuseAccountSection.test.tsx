import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MuseAccountSection } from "./MuseAccountSection";

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  refresh: vi.fn(),
  account: {} as Record<string, unknown>,
}));

vi.mock("@/lib/runtime", () => ({ invokeCommand: mocks.invoke }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("./hooks/useManagedAuth", () => ({
  useManagedAuth: () => ({
    accounts: [mocks.account],
    hasAnyAccount: true,
    refetchStatus: mocks.refresh,
  }),
}));

let container: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.clearAllMocks();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

describe("Muse account details", () => {
  it("shows zero weekly usage, reset, extra balance and each session state", async () => {
    mocks.account = {
      id: "web",
      provider: "muse_web",
      museQuota: {
        tiers: [{ name: "weekly", utilization: 0 }],
        extra: { resetText: "10月30日", balance: "剩餘 20 億個憑證", extraUsedPercent: 7.25 },
      },
      museHealth: { authentication: "valid", workspace: "ready", page: "unavailable" },
    };
    await act(async () => root.render(<MuseAccountSection provider="muse_web" selectedAccountId="web" />));
    for (const detail of ["muse.weekly 0%", "10月30日", "muse.extra 7.25%", "剩餘 20 億個憑證",
      "muse.authentication muse.health.valid", "muse.workspace muse.health.ready", "muse.page muse.health.unavailable"]) {
      expect(container.textContent).toContain(detail);
    }
  });

  it("distinguishes a rejected key and stale weekly observation from a fresh short window", async () => {
    mocks.account = {
      id: "code", provider: "muse_oauth", authIdentityGeneration: 4,
      entitlementStatus: "issuance_denied",
      museCredentials: { canReissue: true, canInfer: false, keyRejected: true },
      museQuota: { tiers: [
        { name: "weekly", utilization: 93, observedAtMs: 1000, stale: true },
        { name: "window", utilization: 0, observedAtMs: 5000, resetsAt: 9000, windowDurationMins: 15 },
      ] },
    };
    await act(async () => root.render(<MuseAccountSection provider="muse_oauth" showLoggedInAccounts />));
    for (const text of ["muse.recheck", "muse.keyRejected", "muse.weekly muse.stale", "muse.window 0%", "muse.duration", "muse.resets"]) {
      expect(container.textContent).toContain(text);
    }
    expect(container.textContent).not.toContain("93%");
    expect(container.textContent?.match(/muse.observed/g)).toHaveLength(2);
  });

  it("rechecks the selected grant and never sends a device credential to the browser API", async () => {
    mocks.account = {
      id: "code",
      provider: "muse_oauth",
      authIdentityGeneration: 3,
      entitlementStatus: "subscription_required",
      museCredentials: { canReissue: true, canInfer: false },
      museQuota: { tiers: [{ name: "window", utilization: 100 }] },
    };
    await act(async () => root.render(<MuseAccountSection provider="muse_oauth" showLoggedInAccounts />));
    expect(container.textContent).toContain("muse.window 100%");
    const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "muse.recheck");
    expect(button).toBeDefined();
    await act(async () => button!.click());
    expect(mocks.invoke).toHaveBeenCalledWith("muse_recheck_subscription", {
      accountId: "code", authIdentityGeneration: 3,
    });
    expect(mocks.refresh).toHaveBeenCalledTimes(1);
    mocks.account.museCredentials = { canReissue: false, canInfer: true };
    await act(async () => root.render(<MuseAccountSection provider="muse_oauth" showLoggedInAccounts />));
    expect(container.textContent).toContain("muse.keyReady");
    expect(container.textContent).toContain("muse.reauthorize");
    expect(container.textContent).not.toContain("muse.recheck");
  });
});
