import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { WorkspaceScope, OWNER_SCOPE } from "@/lib/workspaceScope";
import type { UsageFilters } from "@/types/usage";
import { UsageDashboard, type UsageSelection } from "./UsageDashboard";

const owner = "Owner@example.test";
const email = "User@example.test";
function counts(requestCount: number, processedTokens: number, successCount = requestCount, missing = 0) {
  return { requestCount, processedTokens, successCount, missingUsageOnSuccessCount: missing,
    serviceFailureCount: requestCount - successCount, unknownFailureCount: 0, supplementalTokens: 0 };
}
const first = { ...counts(2, 10_000, 1, 1), lastRequestAtMs: 1000 };
const second = { ...counts(8, 140_000_000, 8, 2), lastRequestAtMs: 5000, supplementalTokens: 5000 };
const self = counts(1, 3000);
const shares = [
  { shareId: "a", shareName: "Team", metrics: counts(3, 13_000, 2, 1),
    users: [{ userEmail: email, metrics: first }, { userEmail: owner, metrics: self }] },
  { shareId: "b", shareName: "Lab", metrics: second, users: [{ userEmail: email.toLowerCase(), metrics: second }] },
];
const total = { ...counts(12, 150_000_000, 11, 3), supplementalTokens: 6000 };
const report = vi.fn();
const overview = vi.fn();
const requests = vi.fn();
vi.mock("@/hooks/useUsageEventBridge", () => ({ useUsageEventBridge: () => ({ delay: 0 }) }));
vi.mock("./RequestDetailPanel", () => ({ useRequestDetail: () => ({}) }));
vi.mock("@/lib/query/usage", () => ({
  usageKeys: { dashboard: ["usage-dashboard"] },
  useUsageOverview: (input: unknown) => overview(input),
  useShareUsage: (input: unknown) => report(input),
  useUsageRequests: (input: unknown) => requests(input),
  useUsageTrends: () => ({}),
  useUsageFacets: () => ({ data: { data: { bundles: [], shares, users: [], models: [], clients: [], usageStates: [] } } }),
}));

let root: Root;
let container: HTMLDivElement;
let client: QueryClient;
let selection: { current: UsageSelection | undefined };
beforeEach(async () => {
  await i18n.changeLanguage("zh");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  client = new QueryClient();
  selection = { current: undefined };
  report.mockReturnValue({ data: { data: shares } });
  overview.mockReturnValue({ data: { data: { metrics: total } } });
  requests.mockReturnValue({});
});
afterEach(async () => {
  await act(async () => root.unmount());
  client.clear();
  container.remove();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function show(ownerEmail?: string) {
  const scope = { ...OWNER_SCOPE, ownerEmail };
  await act(async () => root.render(<QueryClientProvider client={client}>
    <WorkspaceScope.Provider value={scope}>
      <UsageDashboard selection={selection} />
    </WorkspaceScope.Provider>
  </QueryClientProvider>));
}
function button(text: string) {
  return Array.from(container.querySelectorAll("button")).find(el => el.textContent?.includes(text));
}
async function click(text: string) {
  expect(button(text), text).toBeDefined();
  await act(async () => button(text)!.click());
}
const people = () => Array.from(container.querySelectorAll("section")).find(el => el.querySelector("h3")?.textContent === "谁在用");
const filters = (): UsageFilters => requests.mock.calls.at(-1)![0].filters;

it("merges people across shares, keeps internal tokens and attributes both residuals exactly once", async () => {
  await show(owner.toLowerCase());
  expect(people()).toBeDefined();
  const rows = people()!.querySelectorAll("button");
  expect(rows).toHaveLength(2);
  expect(rows[0].textContent).toContain(email);
  expect(rows[0].textContent).toContain("10 次");
  expect(rows[0].textContent).toContain("1.4 亿");
  expect(rows[0].querySelector("time")?.dateTime).toBe(new Date(5000).toISOString());
  expect(rows[0].querySelector("time")?.title).toBe("最近使用：" + new Date(5000).toLocaleString("zh-CN"));
  expect(rows[1].textContent).toContain("你自己");
  expect(people()!.textContent).toContain("没记录使用者");
  expect(button("没记录使用者")).toBeUndefined();
  const amounts = Array.from(people()!.querySelectorAll<HTMLElement>("[title][aria-label]"), el => el.title);
  expect(amounts).toEqual(expect.arrayContaining(["140,010,000", "3,000", "9,987,000"]));
  expect(container.querySelector('[title="150,000,000"][aria-label="150,000,000"]')?.textContent).toBe("1.5 亿");
  await click(email);
  for (const query of [overview, report, requests]) expect(query.mock.calls.at(-1)![0].filters.userEmail).toBe(email);
  expect(people()!.textContent).toContain("只看");
  await click("看所有人");
  expect(filters().userEmail).toBeUndefined();
});

it("shows five people first and never guesses the owner", async () => {
  const users = Array.from({ length: 7 }, (_, i) => ({ userEmail: i ? i + "@example.test" : owner, metrics: self }));
  report.mockReturnValue({ data: { data: [{ ...shares[0], metrics: counts(7, 21000), users }] } });
  await show();
  expect(people()?.textContent).not.toContain("你自己");
  expect(button("5@example.test")).toBeUndefined();
  await click("再看 2 人");
  expect(button("6@example.test")).toBeDefined();
});

it("hides owner-only, empty, pending, failed and inconsistent reports", async () => {
  overview.mockReturnValue({ data: { data: { metrics: self } } });
  const only = [{ ...shares[0], users: [{ userEmail: owner, metrics: self }], metrics: self }];
  report.mockReturnValue({ data: { data: only } });
  await show();
  expect(people()).toBeDefined();
  for (const result of [{ data: { data: only } }, { data: { data: [] } }, { data: { data: shares } },
    { isLoading: true, data: { data: shares } }, { isError: true, data: { data: shares } }]) {
    if (result.isLoading || result.isError) overview.mockReturnValue({ data: { data: { metrics: total } } });
    report.mockReturnValue(result);
    await show(owner);
    expect(people()).toBeUndefined();
    expect(container.querySelector('[role="alert"]')).toBeNull();
  }
});

it("suppresses zero details and keeps unassigned internal tokens even with zero unassigned requests", async () => {
  overview.mockReturnValue({ data: { data: { metrics: counts(11, 150_000_000) } } });
  await show();
  expect(container.textContent).not.toMatch(/内部调用用了|进行中 0|服务问题 0|未查明 0|没记到用量|用量记录/);
  expect(people()?.textContent).toContain("没记录使用者");
  expect(people()?.textContent).toContain("0 次");
});

it("defaults to weighted user totals, scopes missing records and folds single-user shares", async () => {
  selection.current = { tab: "shares", range: { preset: "today" } };
  await show();
  const rows = () => Array.from(container.querySelectorAll<HTMLTableRowElement>("tbody tr"));
  expect(button("按用户")?.getAttribute("aria-pressed")).toBe("true");
  const table = container.querySelector("table")!;
  const headings = () => Array.from(table.querySelectorAll("th"), cell => cell.textContent);
  expect.soft(table.classList.contains("min-w-0")).toBe(true);
  expect.soft(table.classList.contains("table-fixed")).toBe(true);
  expect.soft(headings()).toEqual(["用户 / 分享", "Token", "请求数", "成功率", "用量记录"]);
  expect.soft(Array.from(rows()[0].cells, cell => cell.textContent)).toEqual([email, "1.4 亿", "10", "90.0%", "3 次没记到"]);
  expect.soft(rows()[1].cells[0].classList.contains("pl-6")).toBe(true);
  expect(rows()).toHaveLength(4);
  expect(rows()[0].textContent).toContain("90.0%");
  expect(rows()[0].textContent).toContain("1.4 亿");
  expect(rows()[0].textContent).toContain("3 次没记到");
  expect(rows()[1].textContent).toContain("Team");
  expect(rows()[2].textContent).toContain("Lab");
  await click("按分享");
  expect.soft(headings()).toEqual(["分享 / 用户", "Token", "请求数", "成功率", "用量记录"]);
  expect.soft(rows()[0].cells[0].textContent).toBe("Team");
  expect.soft(rows()[1].cells[0].textContent).toBe(email);
  expect.soft(rows()[1].cells[0].classList.contains("pl-6")).toBe(true);
  expect.soft(rows()[3].cells[0].textContent).toContain(email.toLowerCase());
  expect(rows()).toHaveLength(4);
  expect(rows()[3].textContent).toContain("Lab");
  expect(rows()[3].textContent).toContain(email.toLowerCase());
  await click("按用户");
  await act(async () => rows()[0].querySelector("button")!.click());
  expect(filters()).toMatchObject({ userEmail: email, shareId: undefined, outcome: "success", usageState: "missing_on_success" });
});

it("restores every hidden filter, removes chips independently and clears filters without changing dates", async () => {
  selection.current = { tab: "requests", range: { preset: "7d" }, app: "codex", modelKey: JSON.stringify(["codex", "model-x"]),
    userEmail: email, shareId: "a", failure: "rate_limit", clientFamily: "codex", usageState: "missing" };
  await show();
  expect(container.querySelectorAll('[role="combobox"]')).toHaveLength(3);
  expect(container.querySelector('[aria-label*="自动刷新间隔"]')?.getAttribute("aria-label")).toContain("30");
  for (const label of ["分享：Team", "模型：model-x", "结果：被限流", "客户端：Codex", "用量状态："]) expect(button(label), label).toBeDefined();
  await click("更多筛选");
  expect(container.querySelectorAll('[role="combobox"]')).toHaveLength(8);
  for (const value of ["model-x", "Codex", i18n.t("usage.usageState.missing")]) {
    expect(container.querySelector("header")?.textContent).toContain(value);
  }
  await click("更多筛选");
  await click("模型：model-x");
  expect(filters()).toMatchObject({ actualModel: undefined, app: "codex", failure: "rate_limit", shareId: "a" });
  await click("结果：被限流");
  expect(filters()).toMatchObject({ failure: undefined, usageState: "missing" });
  await act(async () => root.render(null));
  await show();
  expect(button("分享：Team")).toBeDefined();
  expect(button("结果：被限流")).toBeUndefined();
  await click("清除筛选");
  expect(Object.values(filters()).every(value => value === undefined)).toBe(true);
  expect(selection.current.range.preset).toBe("7d");
});

it("links missing usage from the card and preserves the success dependency", async () => {
  await show();
  await click("3 次没记到用量");
  expect(filters()).toMatchObject({ outcome: "success", usageState: "missing_on_success" });
  expect(button("用量状态：")).toBeDefined();
  await click("结果：成功");
  expect(filters()).toMatchObject({ outcome: undefined, usageState: undefined });
});
