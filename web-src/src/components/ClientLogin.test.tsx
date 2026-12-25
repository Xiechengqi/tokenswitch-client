import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { LoginPanel } from "./LoginPanel";
import { ClientWebLoginPage, ROUTER_SIGN_IN_PATH } from "./ClientWebLoginPage";
import { ServerSecuritySettings } from "./settings/ServerSecuritySettings";

let root: Root;
let container: HTMLDivElement;
const onAuthenticated = vi.fn();
const originalLocation = window.location;

function stubLocation(search: string) {
  const replace = vi.fn();
  Object.defineProperty(window, "location", {
    configurable: true,
    value: { ...originalLocation, search, replace },
  });
  return replace;
}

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
  Object.defineProperty(window, "location", { configurable: true, value: originalLocation });
  vi.unstubAllGlobals();
});

it("offers no local sign-in once the Client is set up", async () => {
  await act(async () => root.render(
    <LoginPanel
      context={{ mode: "client-login", status: "auth-required", auth: { methods: ["email"] } }}
      onAuthenticated={onAuthenticated}
    />,
  ));
  expect(container.textContent).toContain(i18n.t("server.auth.openRouterConsole"));
  expect(container.querySelector("form")).toBeNull();
  expect(container.querySelector("input")).toBeNull();
});

it("sends the browser to the Router instead of asking for credentials", async () => {
  const replace = stubLocation("");
  await act(async () => root.render(<ClientWebLoginPage />));
  expect(replace).toHaveBeenCalledWith(ROUTER_SIGN_IN_PATH);
  expect(container.querySelector("input")).toBeNull();
});

it("does not loop when the Router sent the browser back", async () => {
  const replace = stubLocation("?login=1");
  await act(async () => root.render(<ClientWebLoginPage />));
  expect(replace).not.toHaveBeenCalled();
  expect(container.textContent).toContain(i18n.t("server.auth.clientWeb.routerUnavailable"));
});

it("waits for an explicit sign-in after clearing an independent credential", async () => {
  const replace = stubLocation("");
  await act(async () => root.render(<ClientWebLoginPage signedOut />));
  expect(replace).not.toHaveBeenCalled();
  expect(container.textContent).toContain(i18n.t("server.auth.clientWeb.signedOut"));
  const button = Array.from(container.querySelectorAll("button")).find(
    item => item.textContent === i18n.t("server.common.login"),
  )!;
  await act(async () => button.click());
  expect(replace).toHaveBeenCalledWith(ROUTER_SIGN_IN_PATH);
});

it("has no password form in the security settings", async () => {
  const send = vi.fn();
  vi.stubGlobal("fetch", send);
  await act(async () => root.render(<ServerSecuritySettings />));
  expect(container.textContent).toContain(i18n.t("settings.serverSecurity.routerSignInDescription"));
  expect(container.querySelector('input[type="password"]')).toBeNull();
  expect(send).not.toHaveBeenCalled();
});
