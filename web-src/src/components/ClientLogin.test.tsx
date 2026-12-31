import { readFileSync } from "node:fs";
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

it.each([
  ["stopped", "对外连接已停止，这个地址暂时打不开。在这台机器上运行下面的命令恢复："],
  ["connecting", "正在连接"],
  ["failed", "还没连上，Client 会自动重试"],
  ["connected", ""],
] as const)("shows the local address and %s status after reload", async (status, message) => {
  await i18n.changeLanguage("zh");
  const url = "https://my-client.router.test";
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  await act(async () => root.render(
    <LoginPanel context={{ mode: "client-login", status: "auth-required",
      auth: { publicConnection: { url, status } } }} onAuthenticated={onAuthenticated} />,
  ));
  expect(container.querySelector("a")?.getAttribute("href")).toBe(url);
  expect(container.textContent).toContain("打开下面的地址，用 TokenSwitch 账号登录。");
  expect(container.textContent).not.toContain("安装邮件");
  expect(container.querySelector('[role="status"]')?.textContent ?? "").toContain(message);
  if (status === "connected") expect(container.querySelector('[role="status"]')).toBeNull();
  const buttons = container.querySelectorAll<HTMLButtonElement>("section button");
  expect(buttons).toHaveLength(status === "stopped" ? 2 : 1);
  await act(async () => buttons[0].click());
  expect(writeText).toHaveBeenCalledWith(url);
  if (status === "stopped") {
    expect(container.textContent).toContain("tokenswitch-client resume");
    await act(async () => buttons[1].click());
    expect(writeText).toHaveBeenCalledWith("tokenswitch-client resume");
  } else {
    expect(container.textContent).not.toContain("tokenswitch-client resume");
  }
});

it.each(["zh", "zh-TW", "ja", "en"])("has local recovery copy in %s", language => {
  for (const key of ["openRouterConsole", "connectionStopped", "connectionFailed", "connecting", "copyAddress", "copyResume"]) {
    expect(i18n.getResource(language, "translation", "server.auth." + key), key).toBeTruthy();
  }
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

it("validates the owner as typed and shows the destination before setup", async () => {
  await i18n.changeLanguage("zh");
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ reachable: true })));
  await act(async () => root.render(
    <LoginPanel context={{ mode: "client-login", status: "setup-required" }}
      onAuthenticated={onAuthenticated} />,
  ));
  const email = container.querySelector<HTMLInputElement>('input[autocomplete="email"]')!;
  const submit = container.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  const typeEmail = async (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(email, value);
    email.dispatchEvent(new Event("input", { bubbles: true }));
  });
  for (const invalid of ["seller", "a@@test.com", "a@example", "a@.test", "a@b..test", "a b@example.test"]) {
    await typeEmail(invalid);
    expect(email.getAttribute("aria-invalid")).toBe("true");
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("邮箱");
    expect(submit.disabled).toBe(true);
  }
  await typeEmail("seller@example.test");
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(submit.disabled).toBe(false);
  expect(container.textContent).toContain("验证码会发到 seller@example.test");
});

it.each(["zh", "zh-TW", "ja", "en"])("shows a copyable local command only for pending activation in %s", async language => {
  await i18n.changeLanguage(language);
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const render = (maskedOwnerEmail?: string) => act(async () => root.render(
    <LoginPanel context={{ mode: "client-login", status: "auth-required",
      auth: { maskedOwnerEmail, ownerEmail: "legacy@example.test" } }} onAuthenticated={onAuthenticated} />,
  ));
  await render("se•••@example.test");
  expect(container.textContent).toContain("se•••@example.test");
  expect(container.textContent).not.toContain("legacy@example.test");
  expect(container.querySelector("code")?.textContent).toBe("tokenswitch-client owner-email");
  await act(async () => container.querySelector<HTMLButtonElement>("section button")!.click());
  expect(writeText).toHaveBeenCalledWith("tokenswitch-client owner-email");
  await render();
  expect(container.querySelector("code")).toBeNull();
  expect(container.textContent).not.toContain("@example.test");
  for (const key of ["invalidOwnerEmail", "setupDestination", "pendingOwner", "copyOwnerCommand"]) {
    expect(i18n.getResource(language, "translation", "server.auth." + key), key).toBeTruthy();
  }
});

it.each(["zh", "zh-TW", "ja", "en"])("keeps a named subdomain generator beside the setup input in %s", async language => {
  await i18n.changeLanguage(language);
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ reachable: true })));
  await act(async () => root.render(
    <LoginPanel context={{ mode: "client-login", status: "setup-required" }} onAuthenticated={onAuthenticated} />,
  ));
  const field = container.querySelector(".subdomain-field")!;
  const input = field.querySelector("input")!;
  const button = field.querySelector("button")!;
  expect(input.nextElementSibling).toBe(button);
  expect(button.getAttribute("aria-label")).toBe(i18n.t("server.auth.generateSubdomain"));
  const sheet = document.createElement("style");
  sheet.textContent = readFileSync(import.meta.dirname + "/../styles.css", "utf8");
  document.head.appendChild(sheet);
  try {
    const layout = getComputedStyle(field);
    expect(layout.display).toBe("grid");
    expect(layout.gridTemplateColumns).toBe("minmax(0, 1fr) auto");
  } finally {
    sheet.remove();
  }
  expect(button.textContent).toBe(i18n.t("server.auth.generateSubdomain"));
  expect(button.closest("label")).toBeNull();
  expect(input.labels?.[0]?.textContent).toContain(i18n.t("server.auth.clientSubdomainAuto"));
});
