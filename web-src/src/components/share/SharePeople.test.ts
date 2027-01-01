import { afterEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { ProviderBundleView } from "@/lib/api/providers";
import { shareApi, type ConnectInfo, type ShareTunnelStatus } from "@/lib/api/share";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { invitationsForPerson } from "@/server/providers/bundles/ShareInvitation";
import { peopleByEmail, matchesPerson, updatePerson, personServiceNames } from "./sharePeopleModel";

const email = "alice@example.test";
const grant = { email, role: "shareto", active: true, revision: 4, policy: { tokenLimit: 10 } };
const service = (id: string, extra = {}) => normalizeShareRecord({
  id, name: id, subdomain: id, status: "active", apiKey: "private-value",
  ownerEmail: "owner@example.test", userGrants: { [email]: grant }, ...extra,
})!;
afterEach(() => vi.restoreAllMocks());

it("groups active manual grants by email, keeps rentals separate and finds services beyond the summary", () => {
  const first = service("first", { ownerOnly: true, userGrants: {
    [email]: { ...grant, email: email.toUpperCase(), usageQuota: { effectiveTokensUsed: 10 } },
    owner: { ...grant, email: "OWNER@example.test" },
    former: { ...grant, email: "former@example.test", active: false },
    internal: { ...grant, email: "internal@example.test", role: "token_market_paused" },
    seat: { ...grant, email: "buyer@example.test", manager: "routerShareMarket" },
  } });
  const people = peopleByEmail([first, service("second", { status: "paused" }), service("third"),
    service("Fourth", { userGrants: { [email]: { ...grant, policy: { expiresAt: 100 }, usageQuota: { effectiveTokensUsed: 2 } } } })]);
  expect(people.map(p => [p.email, p.market])).toEqual([[email, false], ["buyer@example.test", true]]);
  expect(people[0]).toMatchObject({ used: 12, expiry: 100 });
  expect(people[0].items.flatMap(item => item.problems).sort()).toEqual(["exhausted","expired","ownerOnly","paused"]);
  expect(matchesPerson(people[0], "ALICE")).toBe(true);
  expect(matchesPerson(people[0], "fourth")).toBe(true);
  expect(matchesPerson(people[1], "fourth")).toBe(false);
});

it.each([true, false])("rereads and retries a removal exactly once (resolved=%s)", async resolved => {
  const conflict = { code: "tokenswitch_share_user_grant_revision_conflict" };
  const read = vi.spyOn(shareApi, "getDetail").mockResolvedValue(service("one", {
    userGrants: { [email]: { ...grant, revision: 8 } },
  }));
  const write = vi.spyOn(shareApi, "updateUsers").mockRejectedValueOnce(conflict);
  if (resolved) write.mockResolvedValue(service("one", { userGrants: {} }));
  else write.mockRejectedValue(conflict);
  const result = await updatePerson(service("one"), email, null);
  expect(read).toHaveBeenCalledOnce();
  expect(write).toHaveBeenCalledTimes(2);
  expect(write).toHaveBeenLastCalledWith({ shareId: "one", edits: { [email]: { expectedRevision: 8, policy: null } } });
  expect(result.problem).toBe(resolved ? undefined : "conflict");
});

it("does not replace a new grant on an add conflict", async () => {
  const write = vi.spyOn(shareApi, "updateUsers").mockRejectedValue({ code: "tokenswitch_share_user_grant_revision_conflict" });
  vi.spyOn(shareApi, "getDetail").mockResolvedValue(service("one"));
  const result = await updatePerson(service("one", { userGrants: {} }), email, { tokenPeriod: "lifetime" });
  expect(result.problem).toBe("conflict");
  expect(write).toHaveBeenCalledOnce();
});

it.each(["zh", "zh-TW", "en", "ja"])("builds a safe combined invitation in %s", async lang => {
  const t = i18n.getFixedT(lang);
  const healthy = { info: { healthy: true } } as ShareTunnelStatus;
  vi.spyOn(shareApi, "getClientTunnelStatus").mockResolvedValue(healthy);
  vi.spyOn(shareApi, "getTunnelStatus").mockResolvedValue(healthy);
  vi.spyOn(shareApi, "getConnectInfo").mockImplementation(async id => {
    if (id === "broken") throw Error("internal-diagnostic");
    return { shareId: id, subdomain: id, routerDomain: "router.example.test", snippets: [{ key: "private-value" }] } as unknown as ConnectInfo;
  });
  const { text, problems } = await invitationsForPerson([
    service("alpha", { name: "Owner alias A" }), service("beta", { name: "Owner alias B" }), service("blocked", { ownerOnly: true }), service("broken"),
    service("scheduled", { userGrants: { [email]: { ...grant, pendingValueQuota: {
      policy: { valueQuota: { limitUsdMicros: "1000000", tariffPolicyId: "api-equivalent-v1" } },
      retainAccess: false, effectiveFromMs: Date.now() + 86400000,
    } } } }),
    service("spent", { routerSync: { status: "pending" }, userGrants: { [email]: { ...grant, usageQuota: { effectiveTokensUsed: 10 } } } }),
  ], email, t);
  expect(text).not.toContain("Owner alias");
  expect(text).toContain("alpha · https://");
  expect(text).toContain("beta · https://");
  expect(text).toContain("focusId=alpha");
  expect(text).toContain("focusId=beta");
  expect(text?.split(email)).toHaveLength(2);
  expect(text).not.toMatch(/blocked|broken|spent|scheduled|share\.people/);
  expect(problems).toHaveLength(4);
  expect(problems).toContain("spent · " + t("share.invite.userExhausted", { email }));
  expect(JSON.stringify({ text, problems })).not.toMatch(/private-value|internal-diagnostic/);
  expect((await invitationsForPerson([service("alpha")], email, t)).text).toBe(t("share.invite.message", {
    email, subdomain: "alpha", link: "https://router.example.test/?focusKind=share&focusId=alpha",
  }));
});

it("labels duplicate service names with the account or subdomain only in the owner view", () => {
  const rows = [service("one"), service("two"), service("other")];
  const nameOf = personServiceNames(rows, share => share.id === "other" ? undefined : {
    bundle: { name: "Kiro OAuth" } as ProviderBundleView,
    account: share.id === "one" ? "work@example.test" : null,
  });
  expect(rows.map(nameOf)).toEqual(["Kiro OAuth · work@example.test", "Kiro OAuth · two", "other"]);
});

it("uses subdomains only for repeated accounts within the same service name", () => {
  const rows = [service("one"), service("two"), service("three"), service("four"), service("five")];
  const nameOf = personServiceNames(rows, share => ({
    bundle: { name: ["four", "five"].includes(share.id) ? "Kiro OAuth" : "GitHub Copilot" } as ProviderBundleView,
    account: ["three", "five"].includes(share.id) ? "other@example.test" : "work@example.test",
  }));
  expect(rows.map(nameOf)).toEqual([
    "GitHub Copilot · one", "GitHub Copilot · two", "GitHub Copilot · other@example.test",
    "Kiro OAuth · work@example.test", "Kiro OAuth · other@example.test",
  ]);
});

it.each(["zh", "zh-TW", "en", "ja"])("keeps the removal notice short and clear in %s", lang => {
  const t = i18n.getFixedT(lang);
  const notice = t("share.people.effect");
  expect(notice).not.toMatch(/Router|Client/);
  expect(notice).toMatch(/公开|公開|public/);
  expect(notice).toMatch(/用量记录|用量記錄|usage history|使用履歴/);
  if (lang === "zh") {
    expect(notice).toBe("移除后他们马上不能再用这些服务，公开的服务除外。正在进行的请求会做完，用量记录保留。");
    expect(t("share.people.failures", { count: 1 })).toBe("1 个没成功，查看");
    expect(t("share.people.syncing")).toBe("正在同步，好了会在这里显示邀请");
  }
});

it("saves a new search grant and its quota in one reviewed edit", async () => {
  const share = service("s", { bindings: { codex: "bundle" }, grantCapabilityPolicy: true, configRevision: 2, userGrants: {} });
  const policy = { tokenLimit: 100, tokenPeriod: "lifetime" as const };
  const preview = vi.spyOn(shareApi, "previewGrantCapabilities").mockResolvedValue({
    displayVersion: 3, configRevision: 2, shareId: "s", rows: [], ready: true, unavailable: false,
    expiresAt: Date.now() + 50000, previewCredential: "review",
  });
  vi.spyOn(shareApi, "preflightProviderBundleShare").mockResolvedValue({ canShare: true } as never);
  const plain = vi.spyOn(shareApi, "updateUsers").mockResolvedValue(share);
  const save = vi.spyOn(shareApi, "saveProviderBundleShare").mockResolvedValue(service("s", {
    grantCapabilityPolicy: true, routerSync: { status: "synced" }, userGrants: { [email]: { ...grant, policy: { ...policy, allowedOperations: ["tool.web_search"] } } },
  }));
  const result = await updatePerson(share, email, policy, "bundle");
  expect(plain).not.toHaveBeenCalled();
  expect(result.problem).toBeUndefined();
  expect(preview).toHaveBeenCalledOnce();
  expect(save).toHaveBeenCalledWith(expect.objectContaining({
    userGrantEdits: { [email]: { expectedRevision: 0, policy } },
    grantCapabilityEdits: { [email]: { expectedRevision: 0, operations: ["tool.web_search"] } },
  }));
});
