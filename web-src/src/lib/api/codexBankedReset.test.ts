import { beforeEach, describe, expect, it, vi } from "vitest";

const runtimeMocks = vi.hoisted(() => ({
  invokeCommand: vi.fn(),
}));

vi.mock("@/lib/runtime", () => ({
  invokeCommand: runtimeMocks.invokeCommand,
}));

import {
  codexBankedResetApi,
  consumeCodexBankedReset,
  getCodexBankedResetStatus,
  parseResetBoundaryUtc,
} from "./codexBankedReset";

beforeEach(() => {
  runtimeMocks.invokeCommand.mockReset();
  runtimeMocks.invokeCommand.mockResolvedValue({});
});

describe("Codex Banked Reset API", () => {
  it("checks the persisted account, workspace, identity and both revisions for automatic redemption", async () => {
    const target = { providerId: "p", accountId: "a", expectedRevision: 17 };
    const policy = { accountId: "a", workspaceId: "w", identity: "owner", policyRevision: 2 };
    await codexBankedResetApi.getPolicy(target);
    await codexBankedResetApi.setPolicy(target, policy, "before_expiry", 3);
    expect(runtimeMocks.invokeCommand.mock.calls).toEqual([
      ["get_codex_banked_reset_policy", target],
      ["set_codex_banked_reset_policy", { ...target, ...policy, mode: "before_expiry", leadMinutes: 3 }],
    ]);
  });

  it("retains exact UTC milliseconds and rejects invalid calendar dates and ambiguous time zones", () => {
    expect(parseResetBoundaryUtc("2026-11-29T00:55:32.776Z")).toBe(Date.UTC(2026, 10, 29, 0, 55, 32, 776));
    expect(parseResetBoundaryUtc("2026-11-29T01:00:17Z")).toBe(Date.UTC(2026, 10, 29, 1, 0, 17));
    for (const time of ["2026-11-31T00:00:00Z", "2026-11-29T01:00:17", "11/29/2026Z", "2026-11-29T01:00:17.1234Z"]) {
      expect(parseResetBoundaryUtc(time)).toBeNaN();
    }
  });

  it("scopes status and consume commands to the persisted Provider revision", async () => {
    const target = {
      providerId: "openai-oauth",
      expectedRevision: 7,
      accountId: "account-a",
    };

    await getCodexBankedResetStatus(target, true);
    await consumeCodexBankedReset(target, " credit-a ");

    expect(runtimeMocks.invokeCommand).toHaveBeenNthCalledWith(
      1,
      "codex_banked_reset_status",
      { ...target, force: true },
    );
    expect(runtimeMocks.invokeCommand).toHaveBeenNthCalledWith(
      2,
      "codex_banked_reset_consume",
      { ...target, creditId: "credit-a" },
    );
  });
});
