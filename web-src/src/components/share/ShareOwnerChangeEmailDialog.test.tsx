import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QueryClient, QueryClientProvider, useQuery } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { toast } from "sonner";
import i18n from "@/i18n";
import App from "@/App";
import * as embedded from "@/lib/embeddedAuth";
import * as auth from "@/lib/api/auth";
import { shareKeys } from "@/lib/query/share";
import { readRouterAccessToken, setRouterApiToken, SERVER_AUTH_EXPIRED_EVENT } from "@/lib/routerAuth";
import { ShareOwnerChangeEmailDialog } from "./ShareOwnerChangeEmailDialog";

vi.mock("sonner", () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
vi.mock("@/lib/clientBinding", () => ({
  initializeClientBinding: vi.fn(),
  clientBindingHeaders: () => ({}),
}));
vi.mock("@/ServerApp", () => ({
  default: () => {
    useQuery({ queryKey: ["settings"], queryFn: settings, initialData: {}, staleTime: Infinity });
    useQuery({ queryKey: shareKeys.list(), queryFn: shares, initialData: [], staleTime: Infinity });
    useQuery({
      queryKey: shareKeys.clientTunnel(), queryFn: tunnel, initialData: {}, staleTime: Infinity,
    });
    return <ShareOwnerChangeEmailDialog open currentEmail="old@test.local"
      onOpenChange={onOpenChange} />;
  },
}));

const originalLocation = window.location;
const replace = vi.fn();
const settings = vi.fn(async () => ({}));
const shares = vi.fn(async () => []);
const tunnel = vi.fn(async () => ({}));
const expired = vi.fn();
const onOpenChange = vi.fn();
let client: QueryClient;
let root: Root;
let container: HTMLDivElement;
let email: HTMLInputElement;
let code: HTMLInputElement;

async function edit(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function click(label: string) {
  const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent === label);
  await act(async () => {
    button!.focus();
    button!.click();
    await new Promise(resolve => setTimeout(resolve, 0));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn());
  window.addEventListener(SERVER_AUTH_EXPIRED_EVENT, expired);
  await i18n.changeLanguage("zh");
  client = new QueryClient();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  Object.defineProperty(window, "location", {
    configurable: true, value: { ...originalLocation, search: "", replace },
  });
  vi.spyOn(auth, "isRemoteWebMode").mockReturnValue(true);
  localStorage.setItem("tokenswitch_router_auth_v2", JSON.stringify({
    authProvider: "router", accessToken: "fixture", email: "old@test.local",
  }));
});

async function openApp(response: Response) {
  vi.mocked(fetch).mockResolvedValueOnce(response);
  await act(async () => root.render(
    <QueryClientProvider client={client}><App /></QueryClientProvider>,
  ));
  vi.mocked(fetch).mockClear();
}

async function openDialog(context = { localOwner: true, ownerChangeRequiresLogin: false }) {
  await openApp(Response.json({ mode: "local-admin", ...context }));
  email = document.querySelector<HTMLInputElement>("#share-owner-new-email")!;
  code = document.querySelector<HTMLInputElement>('input[autocomplete="one-time-code"]')!;
  await edit(email, "new@test.local");
  await edit(code, "123456");
}

afterEach(async () => {
  window.removeEventListener(SERVER_AUTH_EXPIRED_EVENT, expired);
  await act(async () => root.unmount());
  client.clear();
  container.remove();
  localStorage.removeItem("tokenswitch_router_auth_v2");
  Object.defineProperty(window, "location", { configurable: true, value: originalLocation });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it.each([
  [400, "owner_change_code_rejected", "验证码不正确或已过期。请核对，或重新发送。"],
  [429, "owner_change_code_exhausted", "试错次数太多。请重新发送验证码。"],
] as const)("keeps the dialog and focuses the code after %s without a session retry", async (status, reason, message) => {
  await openDialog();
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ code: reason, error: "Router rejection" }, { status }));
  await click(i18n.t("share.ownerChange.submit"));
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(fetch).toHaveBeenCalledWith("/web-api/invoke/email_auth_change_owner_email", expect.objectContaining({ mode: "same-origin" }));
  expect(expired).not.toHaveBeenCalled();
  expect(onOpenChange).not.toHaveBeenCalled();
  expect(email.value).toBe("new@test.local");
  expect(code.value).toBe("123456");
  const alert = document.querySelector('[role="dialog"] [role="alert"]');
  expect(alert?.textContent).toBe(message);
  expect(code.compareDocumentPosition(alert!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(code.getAttribute("aria-describedby")).toBe(alert!.id);
  expect(code.getAttribute("aria-invalid")).toBe("true");
  expect(document.activeElement).toBe(code);
  expect(toast.error).not.toHaveBeenCalled();

  if (status === 400) await edit(code, "123457");
  else await edit(email, "another@test.local");
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(code.getAttribute("aria-invalid")).not.toBe("true");
});

it("clears the inline error after resending and still closes on success", async () => {
  await openDialog();
  vi.mocked(fetch)
    .mockResolvedValueOnce(Response.json({ code: "owner_change_code_exhausted" }, { status: 429 }))
    .mockResolvedValueOnce(Response.json({ ok: true }))
    .mockResolvedValueOnce(Response.json({ email: "new@test.local" }));
  await click(i18n.t("share.ownerChange.submit"));
  expect(document.querySelector('[role="alert"]')).not.toBeNull();
  await click(i18n.t("server.auth.clientWeb.sendCode"));
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(code.getAttribute("aria-invalid")).not.toBe("true");
  await edit(code, "654321");
  await click(i18n.t("share.ownerChange.submit"));
  expect(onOpenChange).toHaveBeenCalledWith(false);
  expect(fetch).toHaveBeenCalledTimes(3);
});

it("keeps the toast for other Router failures", async () => {
  await openDialog();
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ error: "Client activation required" }, { status: 502 }));
  await click(i18n.t("share.ownerChange.submit"));
  expect(toast.error).toHaveBeenCalledWith(expect.stringContaining("Client activation required"));
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(onOpenChange).not.toHaveBeenCalled();
});

async function submitChange() {
  vi.mocked(fetch).mockResolvedValueOnce(Response.json({ email: "new@test.local" }));
  await click("确认换绑");
}

function expectRouterLogin() {
  expect(readRouterAccessToken()).toBeNull();
  expect(expired).toHaveBeenCalledTimes(1);
  expect(replace).toHaveBeenCalledExactlyOnceWith("/?login=1");
  expect(document.querySelector('[role="dialog"]')).toBeNull();
}

it.each(["button", "Escape", "outside"])("keeps the transfer result above the console until %s", async (exit) => {
  await openDialog({ localOwner: false, ownerChangeRequiresLogin: true });
  await submitChange();
  expect(settings).not.toHaveBeenCalled();
  expect(shares).not.toHaveBeenCalled();
  expect(tunnel).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(fetch).toHaveBeenCalledTimes(1);
  const dialog = document.querySelector('[role="dialog"]')!;
  expect(dialog.textContent).toContain("归属邮箱已改为 new@test.local");
  expect(dialog.textContent).toContain("当前登录的邮箱不能再管理这台 Client。请用新邮箱登录。");
  expect(dialog.querySelectorAll("button")).toHaveLength(1);
  expect(readRouterAccessToken()).toBeTruthy();
  if (exit === "button") await click("用新邮箱登录");
  if (exit === "Escape") await act(async () => {
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  if (exit === "outside") {
    await new Promise(resolve => setTimeout(resolve, 0));
    await act(async () => {
      const overlay = dialog.previousElementSibling as HTMLElement;
      overlay.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true }));
      overlay.click();
    });
  }
  expectRouterLogin();
});

it.each(["direct", "Client API token", "Router admin API token"])("refreshes after a transfer with %s", async (login) => {
  if (login === "direct") vi.mocked(auth.isRemoteWebMode).mockReturnValue(false);
  else setRouterApiToken("fixture");
  await openDialog({ localOwner: login !== "Router admin API token", ownerChangeRequiresLogin: false });
  await submitChange();
  expect(settings).toHaveBeenCalledTimes(1);
  expect(shares).toHaveBeenCalledTimes(1);
  expect(tunnel).toHaveBeenCalledTimes(1);
  expect(onOpenChange).toHaveBeenCalledWith(false);
  expect(toast.success).toHaveBeenCalledWith("归属邮箱已改为 new@test.local");
  expect(expired).not.toHaveBeenCalled();
});

function forbidden() {
  return new Response("client-web-forbidden", {
    status: 403, headers: { "x-share-router-error-reason": "client-web-forbidden" },
  });
}

it.each(["initial", "focus"])("lets only the rejected login switch accounts on %s", async (when) => {
  if (when === "initial") await openApp(forbidden());
  else {
    await openApp(Response.json({ mode: "local-admin", auth: { ownerEmail: "private@test.local" } }));
    vi.mocked(fetch).mockResolvedValueOnce(forbidden());
    await act(async () => { window.dispatchEvent(new Event("focus")); });
  }
  expect(container.textContent).toContain("old@test.local 不能管理这台 Client。请用归属邮箱登录。");
  expect(container.textContent).not.toContain("private@test.local");
  expect(replace).not.toHaveBeenCalled();
  await click("换个邮箱登录");
  expectRouterLogin();
});

it("does not guess an owner email for a rejected Router API token", async () => {
  setRouterApiToken("fixture");
  await openApp(new Response("client-web-forbidden", { status: 403 }));
  expect(container.textContent).toContain("请用归属邮箱登录。");
  expect(container.textContent).not.toContain("@");
  await click("换个邮箱登录");
  expectRouterLogin();
});

it.each(["leased", "tenant", "other"])("preserves the %s 403 flow", async (kind) => {
  if (kind === "tenant") vi.spyOn(embedded, "isTenantWindow").mockReturnValue(true);
  await openApp(kind === "leased" ? Response.json({ code: "workspace_leased" }, { status: 403 })
    : kind === "tenant" ? forbidden() : new Response("client-web-scope-changed", { status: 403 }));
  expect(container.textContent).toContain(kind === "leased" ? i18n.t("lease.ownerLocked")
    : kind === "tenant" ? i18n.t("lease.routerHelp") : i18n.t("operationError.forbidden"));
  expect(container.textContent).not.toContain("换个邮箱登录");
  expect(replace).not.toHaveBeenCalled();
});
