import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { AntigravityOAuthSection } from "./AntigravityOAuthSection";

const google = new URL("https://accounts.google.com/o/oauth2/v2/auth");
google.searchParams.set("redirect_uri", "https://antigravity.google/oauth-callback");
const session = { device_code: "state", verification_uri: google.href };
const auth = {
  deviceCode: session as typeof session | undefined,
  accounts: [] as Pick<ManagedAuthAccount, "id" | "email" | "authIdentityGeneration" | "antigravityProject">[],
  isPolling: true,
  submitOauthCallback: vi.fn().mockResolvedValue({ id: "account" }),
  addAccountWithMode: vi.fn(),
  manageAntigravityProject: vi.fn(),
};
const copy = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("./hooks/useManagedAuth", () => ({ useManagedAuth: () => auth }));
vi.mock("@/lib/clipboard", () => ({ copyText: copy }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

afterEach(() => {
  auth.deviceCode = session;
  auth.accounts = [];
  vi.clearAllMocks();
  vi.restoreAllMocks();
});

it("shows a copyable Google link and submits only the pasted code", async () => {
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  const host = document.createElement("div");
  const root = createRoot(host);
  const selectAccount = vi.fn();
  try {
    await act(async () => root.render(<AntigravityOAuthSection onAccountSelect={selectAccount} />));
    const link = host.querySelector("a")!;
    expect(link.href).toBe(google.href);
    expect(link.target).toBe("_blank");
    expect(open).not.toHaveBeenCalled();
    const buttons = Array.from(host.querySelectorAll("button"));
    expect(host.querySelector("select, [role=combobox]")).toBeNull();
    await act(async () => buttons.find(b => b.textContent === "agyCode.regenerate")!.click());
    expect(auth.addAccountWithMode).toHaveBeenCalledExactlyOnceWith("web_paste");
    await act(async () => buttons.find(b => b.textContent === "accountAuth.copyLink")!.click());
    expect(copy).toHaveBeenCalledWith(google.href);
    expect(host.querySelectorAll("input")).toHaveLength(1);
    host.querySelector("input")!.value = " 4/example ";
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(auth.submitOauthCallback).toHaveBeenCalledWith("4/example");
    expect(selectAccount).toHaveBeenCalledExactlyOnceWith({ id: "account" });
    const loopback = new URL(google);
    loopback.searchParams.set("redirect_uri", "http://127.0.0.1/callback");
    auth.deviceCode = { ...session, verification_uri: loopback.href };
    await act(async () => root.render(<AntigravityOAuthSection />));
    expect(host.querySelector("a, input")).toBeNull();
    expect(open).not.toHaveBeenCalled();
  } finally {
    auth.deviceCode = session;
    await act(async () => root.unmount());
  }
});

it.each([
  { status: "setup_required", catalogReady: false, label: "unavailable" },
  { status: "ready_without_project", catalogReady: true, label: "ready" },
  { status: "ready", catalogReady: null, label: "unchecked" },
  { status: "confirmation_pending", catalogReady: false, label: "confirmation_pending" },
  { status: "provisioning", catalogReady: true, label: "ready" },
  { status: "ineligible", catalogReady: false, label: "ineligible" },
  { status: "validation_required", catalogReady: false, label: "validation_required" },
] as const)("shows account authorization and model availability for $status", async ({ status, catalogReady, label }) => {
  auth.deviceCode = undefined;
  auth.accounts = [{
    id: "agy:test-account",
    email: "tester@example.org",
    authIdentityGeneration: 7,
    antigravityProject: { status, catalogReady, checkedAtMs: 100 },
  }];
  const host = document.createElement("div");
  const root = createRoot(host);
  try {
    await act(async () => root.render(<AntigravityOAuthSection />));
    expect(host.textContent).toContain("agyCode.authorized");
    expect(host.querySelector('[role="status"]')?.textContent).toBe(`agyCode.project.${label}`);
    const buttons = Array.from(host.querySelectorAll("button"));
    const open = buttons.find((button) => button.textContent === "agyCode.project.open");
    expect(open).toBeUndefined();
    const validate = host.querySelector("a");
    expect(validate?.href).toBe(status === "validation_required" ? "https://antigravity.google/" : undefined);
    const check = buttons.find((button) => button.textContent === "agyCode.project.check");
    await act(async () => check!.click());
    expect(auth.manageAntigravityProject).toHaveBeenCalledExactlyOnceWith({
      accountId: "agy:test-account",
      authIdentityGeneration: 7,
      action: "check",
    });
  } finally {
    await act(async () => root.unmount());
  }
});
