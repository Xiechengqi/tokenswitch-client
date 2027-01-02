import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { UsageDashboard } from "./UsageDashboard";

const events = new Map<string, () => void>();
vi.mock("@/hooks/useServerEvent", () => ({
  useServerEvent: (name: string, callback: () => void) => events.set(name, callback),
}));
vi.mock("./RequestDetailPanel", () => ({ useRequestDetail: () => ({}) }));
const overview = { data: { metrics: { requestCount: 12, processedTokens: 1234, successCount: 12 }, serviceFailures: [] } };
const api = vi.hoisted(() => ({
  overview: vi.fn(), trends: vi.fn(), facets: vi.fn(), shares: vi.fn(), requests: vi.fn(),
}));
vi.mock("@/lib/api/usage", () => ({ usageApi: api }));

let root: Root;
let container: HTMLDivElement;
let client: QueryClient;
beforeEach(async ({ onTestFinished }) => {
  if (!HTMLElement.prototype.scrollIntoView) {
    HTMLElement.prototype.scrollIntoView = vi.fn();
    onTestFinished(() => { Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView"); });
  }
  await i18n.changeLanguage("zh");
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  client = new QueryClient();
  for (const call of Object.values(api)) call.mockResolvedValue({ data: [] });
  api.facets.mockResolvedValue({ data: { users: [], bundles: [], shares: [], models: [], clients: [], usageStates: [] } });
  api.overview.mockResolvedValue(overview);
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
  events.clear();
  vi.resetAllMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function tick(ms: number) {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
}
async function show() {
  await act(async () => root.render(<QueryClientProvider client={client}><UsageDashboard /></QueryClientProvider>));
  await tick(0);
}
function rounds(n: number) {
  for (const call of Object.values(api)) expect(call).toHaveBeenCalledTimes(n);
}
function burst() {
  act(() => {
    for (let i = 0; i < 10; i++) {
      events.get("usage.created")!();
      events.get("usage.updated")!();
    }
  });
}
const refresh = () => container.querySelector<HTMLButtonElement>('button[title*="自动刷新"]')!;

async function openIntervals() {
  await act(async () => refresh().click());
  return document.querySelector<HTMLElement>('[role="listbox"]')!;
}

async function choose(label: string, openList?: HTMLElement) {
  const list = openList ?? await openIntervals();
  const item = [...list.querySelectorAll<HTMLElement>('[role="option"]')].find(el => el.textContent === label)!;
  await act(async () => item.click());
  await tick(0);
}

it("refreshes immediately when changing the interval, then uses the new interval", async () => {
  await show();
  await choose("每 10 秒");
  rounds(2);
  await tick(9999);
  rounds(2);
  await tick(1);
  rounds(3);
  await choose("关闭");
  rounds(4);
  await tick(65000);
  rounds(4);
});

it("shows the extended interval as a non-option only in the open menu and skips overlapping selections", async () => {
  api.trends.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [], scanMs: 2000 }), 2000)));
  await show();
  await choose("每 10 秒");
  rounds(1);
  await tick(2000);
  const hint = "记录较多，约 40 秒刷新一次";
  expect(refresh().title).toContain(hint);
  expect(document.body.textContent).not.toContain(hint);
  const list = await openIntervals();
  expect(list.textContent).toContain(hint);
  expect(list.querySelectorAll('[role="option"]')).toHaveLength(4);
  expect(document.getElementById(list.getAttribute("aria-describedby")!)?.textContent).toBe(hint);
  await choose("每 30 秒", list);
  rounds(2);
  expect((await openIntervals()).textContent).not.toContain("记录较多");
});

it("coalesces bursts and schedules from the last response, without cancelling an active round", async () => {
  let finish!: () => void;
  api.requests.mockResolvedValueOnce({ data: [] }).mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ data: [], scanMs: 2000 });
  }));
  await show();
  burst();
  await tick(4999);
  rounds(1);
  await tick(1);
  rounds(2);
  burst();
  await tick(2000);
  rounds(2);
  expect(container.querySelector('[title="1,234"]')).toBeTruthy();
  await act(async () => finish());
  await tick(0);
  expect(refresh().title).toContain("40 秒");
  await tick(39999);
  rounds(2);
  await tick(1);
  rounds(3);
  await tick(1);
  expect(refresh().title).not.toContain("记录较多");
});

it("waits only five seconds after a four-second response with a short scan", async () => {
  api.trends.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [], scanMs: 40 }), 4000)));
  await show();
  burst();
  await tick(4000);
  expect(refresh().title).not.toContain("记录较多");
  await tick(4999);
  rounds(1);
  await tick(1);
  rounds(2);
});

it("uses the largest scan of the round for the quiet timer and hint", async () => {
  api.trends.mockResolvedValueOnce({ data: [], scanMs: 3500 });
  api.requests.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [], scanMs: 40 }), 4000)));
  await show();
  await tick(4000);
  expect(refresh().title).toContain("记录较多，约 70 秒刷新一次");
  await tick(69999);
  rounds(1);
  await tick(1);
  rounds(2);
  expect(refresh().title).not.toContain("记录较多");
});

it("uses the round duration as a floor when scanMs is missing", async () => {
  api.requests.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [] }), 8000)));
  await show();
  burst();
  await tick(15999);
  rounds(1);
  await tick(1);
  rounds(2);
});

it("keeps events and timers off while still applying a filter immediately", async () => {
  await show();
  await choose("关闭");
  rounds(2);
  burst();
  await tick(65000);
  rounds(2);
  await act(async () => container.querySelector<HTMLButtonElement>('button[aria-label="Codex"]')!.click());
  expect(api.overview).toHaveBeenCalledTimes(3);
  expect(api.overview).toHaveBeenLastCalledWith(expect.objectContaining({ app: "codex" }));
});

it("waits while hidden and catches up only when due", async () => {
  const visible = vi.spyOn(document, "visibilityState", "get");
  const change = async (value: DocumentVisibilityState) => {
    visible.mockReturnValue(value);
    await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
    await tick(0);
  };
  await show();
  await change("hidden");
  await tick(1000);
  await change("visible");
  rounds(1);
  await change("hidden");
  burst();
  await tick(65000);
  rounds(1);
  await change("visible");
  rounds(2);
});

it("shows the initial error and waits for the next round after busy responses", async () => {
  api.overview.mockRejectedValueOnce(new Error("429")).mockRejectedValueOnce(new Error("503"));
  await show();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("读取失败");
  await tick(29999);
  rounds(1);
  await tick(30000);
  rounds(2);
  await tick(1);
  rounds(3);
});

it("measures the last response even if the page is hidden during a slow refresh", async () => {
  const visible = vi.spyOn(document, "visibilityState", "get");
  api.trends.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [], scanMs: 2000 }), 2000)));
  api.requests.mockImplementationOnce(() => new Promise(resolve => setTimeout(() => resolve({ data: [], scanMs: 5000 }), 5000)));
  await show();
  visible.mockReturnValue("hidden");
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  await tick(60000);
  visible.mockReturnValue("visible");
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  await tick(44999);
  rounds(1);
  await tick(1);
  rounds(2);
});

it("fetches the share tab immediately even though the ranking already observes shares", async () => {
  await show();
  await choose("关闭");
  const tab = Array.from(container.querySelectorAll('[role="tab"]')).find(el => el.textContent === "分享和用户")!;
  await act(async () => { tab.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, button: 0 })); });
  expect(tab.getAttribute("aria-selected")).toBe("true");
  expect(api.shares).toHaveBeenCalledTimes(3);
  expect(api.requests).toHaveBeenCalledTimes(2);
});
