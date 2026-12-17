import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { OWNER_SCOPE, WorkspaceScope } from "@/lib/workspaceScope";
import { SERVER_AUTH_EXPIRED_EVENT } from "@/lib/routerAuth";
import { LoginPanel } from "./LoginPanel";
import { ClientWebLoginPage } from "./ClientWebLoginPage";
import { ServerSecuritySettings } from "./settings/ServerSecuritySettings";

let root: Root;
let container: HTMLDivElement;
const onAuthenticated = vi.fn();

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

it("shows local recovery only when password login is explicitly unavailable", async () => {
  for (const methods of [[], ["email", "apiToken"], ["password"], undefined]) {
    await act(async () => root.render(
      <LoginPanel
        context={{ mode: "client-login", status: "auth-required", auth: { methods } }}
        onAuthenticated={onAuthenticated}
      />,
    ));
    const disabled = methods !== undefined && !methods.includes("password");
    expect(container.textContent?.includes(i18n.t("server.auth.localRecovery"))).toBe(disabled);
    expect(!!container.querySelector("form")).toBe(!disabled);
  }
});

it("keeps independent email and token login without a password or setup form", async () => {
  const fetchMethods = vi.fn().mockResolvedValue(Response.json({
    routerAvailable: true, passwordConfigured: false,
    ownerEmail: "owner@example.com", methods: ["email", "apiToken"],
  }));
  vi.stubGlobal("fetch", fetchMethods);
  await act(async () => root.render(<ClientWebLoginPage onAuthenticated={onAuthenticated} />));
  expect(container.textContent).toContain(i18n.t("server.auth.emailLoginHint"));
  expect(container.textContent).toContain(i18n.t("server.auth.methodEmail"));
  expect(container.textContent).toContain(i18n.t("server.auth.methodApiToken"));
  expect(container.querySelector('input[autocomplete$="password"]')).toBeNull();
  expect(fetchMethods).toHaveBeenCalledTimes(1);
});

it("enables password login with a single new password and requires reauthentication", async () => {
  const send = vi.fn().mockResolvedValue(Response.json({ ok: true }));
  vi.stubGlobal("fetch", send);
  const expired = vi.fn();
  window.addEventListener(SERVER_AUTH_EXPIRED_EVENT, expired, { once: true });
  await act(async () => root.render(
    <WorkspaceScope.Provider value={{ ...OWNER_SCOPE, passwordConfigured: false }}>
      <ServerSecuritySettings />
    </WorkspaceScope.Provider>,
  ));
  expect(container.textContent).toContain(i18n.t("settings.serverSecurity.enablePasswordDescription"));
  expect(container.querySelectorAll('input[type="password"]')).toHaveLength(1);
  const input = container.querySelector("input#server-new-password")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "independent-secret");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => {
    container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
  expect(send).toHaveBeenCalledTimes(1);
  const [url, options] = send.mock.calls[0];
  expect(String(url)).toContain("/web-api/auth/password/set");
  expect(JSON.parse(options.body)).toEqual({ newPassword: "independent-secret" });
  expect(expired).toHaveBeenCalledTimes(1);
});
