import { renderToStaticMarkup } from "react-dom/server";
import { beforeAll, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { ClientStatsTable } from "./ClientStatsTable";
import { ProviderStatsTable } from "./ProviderStatsTable";
import { groupShareUsage } from "./shareUsage";
import type { UsageMetrics } from "@/types/usage";
import { ShareUsageTable } from "./ShareUsageTable";
import { ModelStatsTable } from "./ModelStatsTable";
import { RequestLogTable } from "./RequestLogTable";

const uuid = "12345678-1234-4567-89ab-123456789abc";
const deleted = "abcdef01-1234-4567-89ab-123456789abc";
const props = { range: { preset: "7d" }, filters: {}, refreshIntervalMs: 0 } as const;
const metrics = { processedTokens: 12000, failureCount: 14, requestCount: 14, successCount: 0, serviceFailureCount: 14, unknownFailureCount: 0 };
const services = [
  ["svc-7", "Unique"], ["svc-7", "Unique"], ["svc-8", "Twin"], [uuid, "Twin"], [deleted, deleted],
].map(([bundleId, providerName], index) => ({
  accountRef: "account_0123456789abcdef",
  accountDisplay: index === 1 ? "user@example.com" : "account_0123456789abcdef",
  bundleId, providerName, requestId: String(index), metrics, app: "claude", supportedApps: [],
  surfaces: ["claude", "codex", "gemini"].map((app, i) => ({ app, metrics: { requestCount: [2, 51, 120][i] } })),
}));
const client = {
  metrics: { ...metrics, serviceFailureCount: 8, stoppedCount: 1, blockedCount: 2, rejectedCount: 1, unknownFailureCount: 2 },
  clientFamily: "codex",
  failureOutcomes: [{ value: "upstream_error", requestCount: 14 }],
  failureKinds: [
    { value: "upstream_error", requestCount: 6 },
    { value: "tokenswitch_forward_failed", requestCount: 2 },
  ],
};
const classified = {
  ...client,
  failureReasons: { stopped: 1, timeout: 3, upstream: 5, unknown: 2, blocked: 2, rejected: 1, auth: 0 },
};
vi.mock("./RequestDetailPanel", () => ({ useRequestDetail: () => ({}) }));
vi.mock("@/lib/query/usage", () => ({
  useModelUsage: () => ({ data: { data: [
    { app: "codex", actualModel: "unknown", requestedModels: [], metrics: { ...metrics, blockedCount: 14 } },
    { app: "claude", actualModel: "unknown", requestedModels: ["unknown"], metrics: { ...metrics, blockedCount: 14 } },
  ] } }),
  useClientUsage: () => ({ data: { data: [classified, { ...client, clientFamily: "workbuddy" }] } }),
  useProviderBundles: () => ({ data: { data: services.slice(1) } }),
  useUsageRequests: () => ({ data: { data: services } }),
}));

const report = {
  isLoading: false, isError: false,
  ...groupShareUsage(services.slice(1).map(row => ({
    shareId: row.bundleId, shareName: row.providerName, users: [], metrics: metrics as UsageMetrics,
  }))),
};

beforeAll(() => i18n.changeLanguage("zh"));

it("keeps the service name available when a narrow column truncates it", () => {
  const table = document.createElement("div");
  table.innerHTML = renderToStaticMarkup(<ProviderStatsTable {...props} />);
  expect(table.querySelector("tbody .truncate")?.getAttribute("title")).toBe("Unique");
});

it.each([true, false])("shows the full backend breakdown and uses a single total for old rows, compact=%s", compact => {
  const html = renderToStaticMarkup(<ClientStatsTable {...props} compact={compact} />);
  expect(html).not.toMatch(/upstream_error|tokenswitch_forward_failed/);
  const table = document.createElement("div");
  table.innerHTML = html;
  const [current, legacy] = table.querySelectorAll<HTMLTableRowElement>("tbody tr");
  expect.soft(current.cells[3].textContent).toBe(
    "对方服务出错 5 · 请求超时 3 · 未查明 2 · 被分享限制挡住 2 · 调用方停止 1 · 请求没被接受 1",
  );
  expect.soft(legacy.cells[3].textContent).toBe("其他原因 14");
});

it.each([
  ["服务", <ProviderStatsTable {...props} />],
  ["请求记录", <RequestLogTable {...props} />],
  ["分享", <ShareUsageTable report={report} onRecords={() => {}} />],
] as const)("only disambiguates distinct IDs and missing names in %s", (name, table) => {
  const html = renderToStaticMarkup(table);
  if (name === "请求记录") {
    expect(html).not.toContain("account_0123456789abcdef");
    expect(html).toContain("user@example.com");
  }
  expect(html).not.toContain("svc-7");
  expect(html).not.toContain(uuid);
  expect(html).not.toContain(deleted);
  expect(html).toContain("svc-8");
  expect(html).toContain("12345678");
  expect(html).toContain(name === "分享" ? "已删除的分享" : "已删除的服务");
  expect(html).toContain("abcdef01");
  if (name === "服务") expect(html).toContain("Claude 2 · Codex 51 · Gemini 120");
});

it("distinguishes missing blocked model history from a literal model named unknown", () => {
  const table = document.createElement("div");
  table.innerHTML = renderToStaticMarkup(<ModelStatsTable {...props} />);
  const rows = table.querySelectorAll("tbody tr");
  expect(rows[0].textContent).toContain("没记录");
  expect(rows[1].textContent).toContain("unknown");
});

it.each([<ProviderStatsTable {...props} />, <ModelStatsTable {...props} />])("shortens summary tokens with exact accessible values", table => {
  const host = document.createElement("div");
  host.innerHTML = renderToStaticMarkup(table);
  expect(host.querySelector('[title="12,000"][aria-label="12,000"]')?.textContent).toBe("1.2 万");
});

it("removes the global table minimum and cell rules for two-line mobile requests", () => {
  const host = document.createElement("div");
  host.innerHTML = renderToStaticMarkup(<RequestLogTable {...props} />);
  const table = host.querySelector("table")!;
  const row = table.tBodies[0].rows[1];
  expect.soft(table.classList.contains("max-sm:min-w-0")).toBe(true);
  for (const rule of ["max-sm:[&>td]:border-0", "max-sm:[&>td]:h-auto", "max-sm:grid-cols-[auto_minmax(0,1fr)]"]) {
    expect.soft(row.classList.contains(rule), rule).toBe(true);
  }
  expect.soft(row.cells[4].classList.contains("max-sm:col-span-2")).toBe(true);
  expect.soft(row.cells[4].textContent).toContain("Unique");
});

it("keeps the address beside its current service in per-person usage", () => {
  const rows = groupShareUsage([{
    shareId: "stable-id", shareSlug: "walnut-x", shareName: "New service",
    metrics: metrics as UsageMetrics, users: [{ userEmail: "user@example.test", metrics: metrics as UsageMetrics }],
  }]);
  const html = renderToStaticMarkup(<ShareUsageTable report={{ ...report, ...rows }} onRecords={() => {}} />);
  expect(html).toContain("New service");
  expect(html).toContain("walnut-x");
  expect(html).not.toContain("stable-id");
});
