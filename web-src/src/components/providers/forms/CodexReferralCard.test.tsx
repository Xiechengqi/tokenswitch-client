import { act } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";

import i18n from "@/i18n";
import { CodexReferralPanel } from "./CodexReferralPanel";

const api = vi.hoisted(() => ({
  getEligibility: vi.fn(),
  getTracking: vi.fn(),
  send: vi.fn(),
}));
vi.mock("@/lib/api", () => ({ codexReferralsApi: api }));

describe("Codex referral card", () => {
  it("localizes invitation periods, keeps zero rewards and explains unavailable balances", async () => {
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    const previousLanguage = i18n.language;
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const client = new QueryClient();
    const eligibility = {
      ok: true, shouldShow: true, grants: [], rules: [], remainingSendCapacity: 10,
      timeFrameRules: [{ timeFrame: "month", capacityType: "send", invitesSent: 0, invitesTotal: 10 }],
    };
    const target = { providerId: "p", expectedRevision: 1 };
    const key = ["codex-referrals", "p", 1];
    client.setQueryData([...key, "eligibility"], eligibility);
    client.setQueryData([...key, "tracking"], { ok: true, items: [] });
    try {
      await i18n.changeLanguage("zh");
      await act(async () => root.render(
        <QueryClientProvider client={client}>
          <CodexReferralPanel {...target} />
        </QueryClientProvider>,
      ));
      const card = container.querySelector('section[aria-label="邀请奖励"]')!;
      expect(card.textContent).toContain("本月已使用 0 / 10 个邀请");
      expect(card.textContent).not.toMatch(/month|未设置/);
      expect(card.textContent).toContain("OpenAI 未提供剩余奖励次数");
      expect(card.querySelectorAll("dd")).toHaveLength(1);
      await act(async () => {
        client.setQueryData([...key, "eligibility"], {
          ...eligibility, remainingRewardCapacity: 0,
          timeFrameRules: [{ timeFrame: "unknown_period", capacityType: "reward", invitesSent: 3, invitesTotal: 3 }],
        });
        await new Promise(resolve => setTimeout(resolve, 10));
      });
      expect(card.textContent).toContain("本期已使用 3 / 3 个奖励名额");
      expect(Array.from(card.querySelectorAll("dd"), el => el.textContent)).toEqual(["10", "0"]);
      expect(card.textContent).not.toContain("未提供");
      expect(api.send).not.toHaveBeenCalled();
    } finally {
      await act(async () => root.unmount());
      await i18n.changeLanguage(previousLanguage);
      client.clear();
      container.remove();
    }
  });
});
