import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { OWNER_SCOPE, WorkspaceScope } from "@/lib/workspaceScope";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { SubscriptionQuotaView } from "@/components/SubscriptionQuotaFooter";
import type { SubscriptionQuota } from "@/types/subscription";
import type { ProviderBundleView } from "@/lib/api/providers";
import { marketInterruption } from "@/components/share/MarketSale";
import type { ShareRecord } from "@/lib/api/share";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { ProviderBundleCard } from "./ProviderBundleCard";

function cardBundle() {
  const apps = ["claude", "codex"];
  const bundle = {
    id: "test",
    name: "Devin",
    familyId: "family.devin_oauth",
    testApp: "codex",
    enabledApps: apps,
    supportedApps: apps,
    surfaces: Object.fromEntries(
      apps.map((app) => [
        app,
        {
          app,
          profileId: app + ".devin_oauth",
          providerTypeId: "devin_oauth",
          provider: { id: "test", name: "Devin", meta: { providerType: "devin_oauth" }, settingsConfig: {} },
        },
      ]),
    ),
  } as ProviderBundleView;
  return bundle;
}

function renderCard(share?: ShareRecord, publishError?: string) {
  const bundle = cardBundle();
  const noop = () => {};
  const html = renderToStaticMarkup(
    <QueryClientProvider client={new QueryClient()}>
      <ProviderBundleCard
        bundle={bundle}
        share={share}
        publishError={publishError ? { message: publishError, editAccount: true } : undefined}
        accounts={[]}
        onEdit={noop}
        onDuplicate={noop}
        onDiagnose={noop}
        onRepair={noop}
        onClients={noop}
        onPrepareAccess={noop}
        onDelete={noop}
      />
    </QueryClientProvider>,
  );
  const div = document.createElement("div");
  div.innerHTML = html;
  return div;
}

it("renders only positively verified agent marks and no candidate list", async () => {
  await i18n.changeLanguage("en");
  const div = renderCard();
  const logos = div.querySelector('[aria-label="' + i18n.t("providerBundle.cardClients") + '"]')!;
  // Claude Code, CodeBuddy and WorkBuddy. Codex 0.177.3 and Grok are fixture-only.
  expect(logos.querySelectorAll("button")).toHaveLength(3);
  expect(logos.innerHTML).not.toContain("Pi Agent");
  expect(logos.textContent).toBe("");
});

it("uses measured utilization, omits redundant percent counts and localizes the expiry", async () => {
  await i18n.changeLanguage("zh");
  const quota = {
    tool: "devin_oauth",
    success: true,
    credentialStatus: "valid",
    subscription: { planLabel: "Pro", periodEndAt: new Date(Date.now() + 864000000).toISOString() },
    tiers: [
      {
        name: "weekly",
        label: "Weekly",
        used: 22,
        limit: 100,
        unit: "percent",
        utilization: 22,
        resetsAt: null,
      },
    ],
  } as SubscriptionQuota;
  const html = renderToStaticMarkup(
    <SubscriptionQuotaView
      quota={quota}
      loading={false}
      inline
      refetch={() => {}}
      appIdForExpiredHint="devin_oauth"
    />,
  );
  expect(html).toContain('aria-valuenow="22"');
  expect(html).toContain("10天");
  expect(html).not.toContain("22/100");
});

const dailyUrl = "https://router.example/share-market/?view=selling&focus=s";
const tokenUrl = "https://router.example/token-market/?view=selling&share=s";
const unlisted = { status: "unlisted", canList: false };
function saleCard(daily: object, token: object = unlisted, affectedBuyers = 0) {
  return normalizeShareRecord({
    id: "s", status: "active",
    userGrants: { buyer: { role: "shareto", manager: "routerShareMarket" } },
    marketSale: { daily, token, affectedBuyers, dailyUrl, tokenUrl },
  })!;
}

it("shows which access is on hold while keeping market sales visible", async () => {
  await i18n.changeLanguage("zh");
  const share = normalizeShareRecord({ id: "s", status: "active", ownerOnly: true,
    userGrants: { "alice@example.com": { active: true }, "inactive@example.com": { active: false } } })!;
  expect(renderCard(share).textContent).toContain("目前只给自己用 · 1 位授权用户暂停");
  expect(renderCard({ ...share, freeAccess: true }).textContent).toContain("目前只给自己用 · 公开访问暂停");
  const listed = renderCard({ ...saleCard({ status: "active", whole: true, soldDailyUsd: 1, totalDailyUsd: 1 }), ownerOnly: true });
  expect(listed.textContent).toContain("目前只给自己用");
  expect(listed.textContent).not.toContain("授权用户暂停");
  expect(listed.textContent).toContain("已整租");
});

it("links each market to its seller page, with localized discounts and interruption counts", async () => {
  const share = saleCard(
    { status: "active", whole: false, soldDailyUsd: 45, totalDailyUsd: 120 },
    { status: "active", canList: false, coefficientPpm: 100_000 },
    2,
  );
  await i18n.changeLanguage("zh");
  const card = renderCard(share);
  expect(card.textContent).toContain("市场在售：按天已卖 $45 / $120 · 按量 1 折");
  expect(card.textContent).not.toContain("个车位");
  expect(Array.from(card.querySelectorAll("a"), (a) => a.href)).toEqual(expect.arrayContaining([dailyUrl, tokenUrl]));
  expect(marketInterruption(share.marketSale, i18n.getFixedT("zh"))).toContain("有 2 位付费买家正在使用");
  expect(marketInterruption(share.marketSale, i18n.getFixedT("en"))).toMatch(/^2 paying buyers are/);
  expect(marketInterruption(saleCard({ status: "paused", canList: false }).marketSale, i18n.getFixedT("en"))).toContain("nobody can buy it");
  for (const [locale, discount] of [["en", "90% off"], ["zh-TW", "1 折"], ["ja", "90%オフ"]]) {
    await i18n.changeLanguage(locale);
    expect(renderCard(share).textContent).toContain(discount);
  }
});

it("handles pauses and whole rentals without presenting nominal quota as sales", async () => {
  await i18n.changeLanguage("zh");
  const paused = renderCard(saleCard(unlisted, { status: "paused", canList: false }));
  expect(paused.querySelector('a[href*="/token-market/"]')?.textContent).toBe("按量已暂停");
  expect(paused.textContent).not.toContain("拿去市场卖");
  const waiting = renderCard(saleCard(unlisted, { status: "unavailable", canList: false }));
  expect(waiting.querySelector('a[href*="/token-market/"]')?.textContent).toBe("按量暂未接单");
  const whole = renderCard(saleCard({ status: "active", whole: true, soldDailyUsd: 10, totalDailyUsd: 10 }));
  expect(whole.textContent).toContain("已整租");
  expect(whole.textContent).not.toContain("$10");
});

it("offers pricing only for eligible Shares and keeps the seat count on older Routers", async () => {
  await i18n.changeLanguage("zh");
  const eligible = renderCard(saleCard({ ...unlisted, canList: true }));
  const mine = (sale: ShareRecord) => renderCard({ ...sale, userGrants: {} }).textContent;
  expect(mine(saleCard({ ...unlisted, canList: true }))).toContain("仅自己使用");
  expect(mine(saleCard({ status: "paused", canList: false }))).not.toContain("仅自己使用");
  expect(eligible.querySelector('a[href*="/share-market/"]')?.textContent).toBe("拿去市场卖");
  const blocked = saleCard(unlisted);
  expect(renderCard(blocked).textContent).not.toContain("拿去市场卖");
  expect(marketInterruption(blocked.marketSale, i18n.getFixedT("zh"))).toBeUndefined();
  expect(renderCard({ ...blocked, marketSale: undefined }).textContent).toContain("已出租 1 个车位");
  expect(normalizeShareRecord({ id: "s", marketSale: {} })?.marketSale).toBeUndefined();
});

it("shows both stops, routes repairs and early warnings to their fields and respects tenant permissions", async () => {
  await i18n.changeLanguage("zh");
  const node = document.createElement("div");
  const root = createRoot(node);
  const edit = vi.fn();
  const noop = () => {};
  const client = new QueryClient();
  const render = async (status: string, used: number, hours: number, tenant = false) => {
    const share = normalizeShareRecord({
      id: "test", status, bindings: { codex: "test" }, subdomain: "test",
      tokenLimit: 1000, tokensUsed: used, expiresAt: Date.now() + hours * 3600000,
    })!;
    await act(async () => root.render(
      <QueryClientProvider client={client}>
        <WorkspaceScope.Provider value={tenant ? { role: "tenant", commands: new Set() } : OWNER_SCOPE}>
          <ProviderBundleCard bundle={cardBundle()} share={share} accounts={[]} onEditShare={edit}
            onEdit={noop} onPrepareAccess={noop} onConnect={noop} onDiagnose={noop}
            onClients={noop} onDelete={noop} onDuplicate={noop} />
        </WorkspaceScope.Provider>
      </QueryClientProvider>,
    ));
  };
  const button = (label: string) => [...node.querySelectorAll("button")].find(b => b.textContent === label);
  try {
    await render("paused", 4070, -1);
    expect(node.textContent).toContain("已用 4,070 / 上限 1,000");
    expect(node.querySelectorAll("p.text-destructive")).toHaveLength(2);
    expect(button("恢复接入")).toBeUndefined();
    button("调整额度")!.click();
    expect(edit).toHaveBeenLastCalledWith("quota");
    await render("active", 0, -1);
    expect(button("连接")).toBeUndefined();
    expect(node.textContent).not.toContain("已接入");
    button("延长时间")!.click();
    expect(edit).toHaveBeenLastCalledWith("expiry");
    await render("active", 920, 48);
    button("总额度还剩 8%")!.click();
    expect(edit).toHaveBeenLastCalledWith("quota");
    button("2 天后到期")!.click();
    expect(edit).toHaveBeenLastCalledWith("expiry");
    await render("active", 999, 5);
    expect(button("总额度还剩不到 1%")?.className).toContain("text-amber");
    expect(button("5 小时后到期")).toBeTruthy();
    await render("exhausted", 1000, 5, true);
    expect(node.textContent).toContain("已停止调用");
    expect(button("调整额度")).toBeUndefined();
    expect(button("5 小时后到期")).toBeUndefined();
    await render("paused", 10, 100);
    expect(button("恢复接入")).toBeTruthy();
  } finally {
    await act(async () => root.unmount());
    client.clear();
    await i18n.changeLanguage("en");
  }
});

it("routes active share blocks to the right control or filtered history and hides unactionable alerts", async () => {
  await i18n.changeLanguage("zh");
  const node = document.createElement("div");
  const root = createRoot(node);
  const edit = vi.fn(), usage = vi.fn(), noop = () => {};
  const client = new QueryClient();
  const email = "alice@example.com";
  const share = normalizeShareRecord({ id: "test", status: "active", bindings: { codex: "test" },
    userGrants: { "buyer@example.com": { manager: "routerShareMarket", active: true } } })!;
  const base = { shareId: "test", active: true, count: 5, lastAtMs: 1, userEmail: email, reason: "user_expired" } as const;
  const render = async (rows?: import("@/types/usage").BlockedCaller[], scope = OWNER_SCOPE) => {
    await act(async () => root.render(<QueryClientProvider client={client}>
      <WorkspaceScope.Provider value={scope}>
        <ProviderBundleCard bundle={cardBundle()} share={share} blockedCallers={rows} accounts={[]}
          onEditShare={edit} onOpenUsage={usage} onEdit={noop} onPrepareAccess={noop} onConnect={noop}
          onDiagnose={noop} onClients={noop} onDelete={noop} onDuplicate={noop} />
      </WorkspaceScope.Provider>
    </QueryClientProvider>));
  };
  const button = (label: string) => [...node.querySelectorAll("button")].find(b => b.textContent === label);
  try {
    const tool = { ...base, reason: "capability_disabled" as const, operation: "tool.web_search" as const, count: 3 };
    await render([{ ...tool, count: 2 }, { ...tool, count: 1, userEmail: "bob@example.com" }]);
    expect.soft(node.textContent).not.toContain("用网页搜索被挡");
    await render([tool, { ...tool, userEmail: "buyer@example.com" }, { ...tool, active: false, userEmail: "resolved@example.com" }]);
    const alert = button("alice@example.com 用网页搜索被挡 3 次");
    expect.soft(alert).toBeTruthy();
    expect.soft(node.textContent).not.toMatch(/buyer@|resolved@/);
    alert?.click();
    expect.soft(edit).toHaveBeenLastCalledWith({ email, operation: tool.operation });
    edit.mockClear();
    const image = { ...tool, operation: "image.generate" as const };
    const editImage = { ...tool, operation: "image.edit" as const };
    for (const [rows, label] of [
      [[image, editImage], "1 人因工具没开被挡"],
      [[tool, image, { ...tool, userEmail: "bob@example.com", count: 6 }], "2 人因工具没开被挡"],
    ] as const) {
      await render([...rows, { ...tool, userEmail: "buyer@example.com" }, { ...tool, count: 2 }]);
      expect.soft(node.textContent).not.toContain(email);
      const combined = button(label);
      expect.soft(combined).toBeTruthy();
      combined?.click();
      expect.soft(usage).toHaveBeenCalledWith({ shareId: "test", failure: "capability_disabled" });
      usage.mockClear();
      expect.soft(edit).not.toHaveBeenCalled();
    }
    for (const [locale, label] of [
      ["en", "People blocked by disabled tools: 1"],
      ["ja", "ツールがオフのため 1 人をブロック"],
      ["zh-TW", "1 人因工具沒開被擋"],
    ]) {
      await act(async () => { await i18n.changeLanguage(locale); });
      await render([image, editImage]);
      expect.soft(button(label)).toBeTruthy();
    }
    await act(async () => { await i18n.changeLanguage("zh"); });
    const model = { ...base, reason: "model_not_allowed" as const, count: 3,
      models: [{ model: "gpt-5.4", count: 2 }, { model: "mini", count: 1 }] };
    const occasional = { ...model, count: 2, models: [{ model: "rare", count: 2 }] };
    await render([occasional, { ...occasional, userEmail: "bob@example.com" }]);
    expect.soft(node.textContent).not.toContain("rare");
    await render([model, base, { ...occasional, userEmail: "bob@example.com" },
      { ...model, userEmail: "buyer@example.com" }, { ...model, shareId: "other" }]);
    const single = button("alice@example.com 用了不允许的模型：gpt-5.4、mini，被挡 3 次");
    expect.soft(single).toBeTruthy();
    expect.soft(node.textContent).toContain("alice@example.com 的授权已到期，被挡 5 次");
    single?.click();
    expect.soft(edit).toHaveBeenLastCalledWith("model");
    edit.mockClear();
    const legacy = { ...model, active: null, userEmail: "old@example.com", models: [{ model: null, count: 3 }] };
    await render([model, legacy, { ...model, userEmail: "bob@example.com", count: 6,
      models: [{ model: "claude-haiku", count: 3 }, { model: "gpt-5.4", count: 2 }, { model: null, count: 1 }] }]);
    expect.soft(node.textContent).not.toContain(email);
    expect.soft(node.textContent).not.toContain("×");
    const multiple = button("2 人用了不允许的模型 · gpt-5.4、claude-haiku 等 3 个 · 共 9 次");
    expect.soft(multiple).toBeTruthy();
    multiple?.click();
    expect.soft(edit).toHaveBeenLastCalledWith("model");
    await render([legacy]);
    expect.soft(node.textContent).not.toContain("用了不允许的模型");
    const mixed = { ...model, count: 6, models: [...model.models, ...legacy.models] };
    for (const active of [null, false]) {
      await render([{ ...mixed, active }]);
      expect.soft(node.textContent).not.toContain("用了不允许的模型");
      expect.soft(node.textContent).not.toContain("gpt-5.4");
    }
    await render([{ ...model, count: 6, models: [...model.models, { model: "extra", count: 1 }], omittedModelCount: 2 }]);
    expect.soft(button("alice@example.com 用了不允许的模型：gpt-5.4、mini 等 5 个，被挡 6 次")).toBeTruthy();
    const overlapping = { ...model, count: 5, models: [...model.models, { model: "extra", count: 1 }],
      omittedModelCount: 1, alertModelCount: 4 };
    await render([overlapping, { ...overlapping, userEmail: "bob@example.com" }]);
    expect.soft(button("2 人用了不允许的模型 · gpt-5.4、mini 等 4 个 · 共 10 次")).toBeTruthy();
    await render([{ ...model, active: false }]);
    expect(node.textContent).not.toContain("gpt-5.4");
    for (const [reason, text, target] of [
      ["user_exhausted", "alice@example.com 的额度已用完", { email }],
      ["user_expired", "alice@example.com 的授权已到期", { email }],
      ["owner_only", "只给自己用，alice@example.com 暂时无法调用", "ownerOnly"],
      ["unauthorized", "alice@example.com 不在授权名单里", "addUser"],
      ["app_not_allowed", "alice@example.com 不能用这个接口", { email }],
      ["user_parallel_limit", "alice@example.com 超过个人并发上限 1", { email }],
      ["share_parallel_limit", "总并发上限 8 不够用", "parallel"],
    ] as const) {
      await render([{ ...base, reason, limit: reason === "share_parallel_limit" ? 8 : 1 }]);
      const alert = button(text + "，被挡 5 次")!;
      expect(alert.className).toContain("overflow-wrap:anywhere");
      alert.click();
      expect(edit).toHaveBeenLastCalledWith(target);
    }
    await render([{ ...base, userEmail: "buyer@example.com" }, { ...base, active: false }, { ...base, shareId: "other" },
      { ...base, reason: "user_parallel_limit", limit: 1, count: 2 }, { ...base, reason: "share_parallel_limit", limit: 2, count: 1 },
      ...(["share_exhausted", "share_expired", "share_paused", "quota_unavailable"] as const).map(reason => ({ ...base, reason }))]);
    expect(node.textContent).not.toContain("被挡");
    await render([base, { ...base, reason: "user_exhausted" }, { ...base, userEmail: "bob@example.com", count: 3 }]);
    button("2 人被挡，近 24 小时共 13 次")!.click();
    expect(usage).toHaveBeenCalledWith({ shareId: "test", failure: "blocked" });
    await render([base], { role: "owner", commands: new Set(["list_shares"]) });
    expect(node.textContent).toContain("被挡 5 次");
    expect(button("alice@example.com 的授权已到期，被挡 5 次")).toBeUndefined();
    await render([base], { role: "tenant", commands: new Set(["list_shares"]) });
    expect(node.textContent).not.toContain(email);
    await render([base], { role: "owner", commands: new Set() });
    expect(node.textContent).not.toContain(email);
    await render();
    expect(node.textContent).not.toContain("被挡");
  } finally {
    await act(async () => root.unmount());
    client.clear();
    await i18n.changeLanguage("en");
  }
});

it("keeps a failed connection visible to the owner before a share exists", async () => {
  await i18n.changeLanguage("zh");
  const card = renderCard(undefined, "未能核实账号");
  expect(card.textContent).toContain("未能核实账号");
  expect(card.querySelector('[role="alert"] button')?.textContent).toBe("设置账号");
});
