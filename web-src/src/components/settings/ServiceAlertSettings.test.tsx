import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { HttpResponseError } from "@/lib/runtime";
import { ServiceAlertSettings } from "./ServiceAlertSettings";

const api = vi.hoisted(() => ({
  loadServiceAlerts: vi.fn(),
  saveServiceAlerts: vi.fn(),
  disableServiceAlerts: vi.fn(),
  testServiceAlerts: vi.fn(),
}));
vi.mock("@/lib/server-legacy-api", () => api);

const off = { channel: null, notifyQuota: false, lastSentAtMs: null, lastFailure: null };
const bark = { ...off, channel: { type: "bark", host: "api.day.app", tail: "a1b2" } };
const at = new Date(2026, 6, 30, 14, 2).getTime();
let host: HTMLDivElement;
let root: Root;
let client: QueryClient;

beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  await i18n.changeLanguage("zh");
  Object.values(api).forEach(mock => mock.mockReset());
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  host.remove();
});

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
const button = (text: string) =>
  [...host.querySelectorAll("button")].find(item => item.textContent === text)!;
const input = (label: string) => {
  const id = [...host.querySelectorAll("label")].find(item => item.textContent === label)!.htmlFor;
  return document.getElementById(id) as HTMLInputElement;
};
async function mount(settings: object, defaultOpen = true) {
  api.loadServiceAlerts.mockResolvedValue(settings);
  await act(async () => root.render(
    <QueryClientProvider client={client}><ServiceAlertSettings defaultOpen={defaultOpen} /></QueryClientProvider>,
  ));
  await settle();
}
async function type(label: string, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input(label), value);
    input(label).dispatchEvent(new Event("input", { bubbles: true }));
  });
}
async function press(text: string) {
  await act(async () => button(text).click());
  await settle();
}

it.each([
  [off, "服务停了时发消息告诉你"],
  [bark, "已开启 · Bark"],
  [{ ...bark, lastFailure: { atMs: at, error: { code: "status", status: 502 } } }, "上次没发出去：对方返回 502 · 07/30 14:02"],
])("sums up the state on one line while collapsed", async (settings, text) => {
  await mount(settings, false);
  expect(host.querySelector('[aria-expanded="false"]')?.textContent).toContain(text);
  expect(host.querySelector("form")).toBeNull();
});

it("saves the address, sends a test and then only shows a mask", async () => {
  await mount(off);
  expect(button("保存并发一条测试").disabled).toBe(true);
  await type("地址", "https://api.day.app/synthetic-a1b2");
  api.saveServiceAlerts.mockResolvedValue(bark);
  api.testServiceAlerts.mockResolvedValue({ error: null, settings: { ...bark, lastSentAtMs: at } });
  await press("保存并发一条测试");
  expect(api.saveServiceAlerts).toHaveBeenCalledExactlyOnceWith({
    channel: { type: "bark", url: "https://api.day.app/synthetic-a1b2" }, notifyQuota: false,
  });
  expect(host.querySelector('[role="status"]')?.textContent).toBe("已发出，看看有没有收到");
  expect(host.textContent).toContain("api.day.app …a1b2");
  expect(host.innerHTML).not.toContain("synthetic");
  expect(host.querySelector("label + input")).toBeNull();
});

it("keeps the settings when the test fails and says why", async () => {
  await mount(off);
  await type("地址", "https://api.day.app/key");
  api.saveServiceAlerts.mockResolvedValue(bark);
  api.testServiceAlerts.mockResolvedValue({
    error: { code: "keyword" }, settings: { ...bark, lastFailure: { atMs: at, error: { code: "keyword" } } },
  });
  await press("保存并发一条测试");
  expect(host.querySelector('[role="status"]')?.textContent).toBe(
    "已保存，但没发出去：被对方拒绝，检查关键词是不是 TokenSwitch",
  );
  expect(button("更换")).toBeDefined();
});

it("keeps the form when the address is refused", async () => {
  await mount(off);
  await type("地址", "nonsense");
  api.saveServiceAlerts.mockRejectedValue(
    new HttpResponseError("invalid", 400, { code: "service_alert_address_invalid" }),
  );
  await press("保存并发一条测试");
  expect(host.querySelector('[role="status"]')?.textContent).toBe("地址不对");
  expect(input("地址").value).toBe("nonsense");
  expect(api.testServiceAlerts).not.toHaveBeenCalled();
});

it("replaces, toggles quota messages and turns alerts off", async () => {
  await mount({ ...bark, channel: { type: "telegram", host: "api.telegram.org", tail: "a1b2" } });
  await press("更换");
  expect(input("机器人 Token").value).toBe("");
  expect(document.activeElement).toBe(input("机器人 Token"));
  const hint = (label: string) =>
    document.getElementById(input(label).getAttribute("aria-describedby")!)?.textContent;
  expect(hint("机器人 Token")).toBe("用 @BotFather 建机器人，再给它发一条消息");
  expect(hint("Chat ID")).toBe("给 @userinfobot 发消息可以查到自己的 ID");
  await type("机器人 Token", "123:abc");
  expect(button("保存并发一条测试").disabled).toBe(true);
  await type("Chat ID", "-1001");
  expect(button("保存并发一条测试").disabled).toBe(false);
  await press("取消");
  api.saveServiceAlerts.mockResolvedValue({ ...bark, notifyQuota: true });
  await act(async () => host.querySelector<HTMLButtonElement>('[role="switch"]')!.click());
  await settle();
  expect(api.saveServiceAlerts).toHaveBeenCalledExactlyOnceWith({ notifyQuota: true });
  expect(host.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("true");
  api.disableServiceAlerts.mockResolvedValue(off);
  await press("关闭通知");
  expect(input("机器人 Token").value).toBe("");
  expect(host.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("false");
});

it("has the same copy keys in every language", () => {
  const keys = (value: object, prefix = ""): string[] => Object.entries(value).flatMap(
    ([key, item]) => typeof item === "string" ? [prefix + key] : keys(item, `${prefix}${key}.`));
  const copy = (lang: string) => keys(i18n.getResource(lang, "translation", "settings.serviceAlerts"));
  for (const lang of ["zh-TW", "en", "ja"]) {
    expect(copy(lang)).toEqual(copy("zh"));
    expect(i18n.getResource(lang, "translation", "health.notifyMe")).toBeTruthy();
  }
});
