import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { connectionError } from "@/utils/publicConnection";
import { repairError } from "./authBinding";
import type { ManagedAuthAccount } from "./api/auth";
import { workspaceMessages } from "./providerErrors";
import { httpResponseError, jsonFetch } from "./runtime";

beforeEach(async () => { await i18n.changeLanguage("zh"); });
afterEach(() => vi.unstubAllGlobals());

it("has a translation in each locale without fallback", () => {
  for (const language of ["zh", "zh-TW", "en", "ja"]) {
    for (const key of workspaceMessages.values()) {
      expect(i18n.getResource(language, "translation", key), language + " " + key).toMatch(/\S/);
    }
  }
});

it("separates the original diagnostics from the localized message", () => {
  const error = httpResponseError({ code: "future_code", error: "bad input" }, 400);
  expect(error.message).toBe("没有完成。服务器返回：bad input");
  expect(error.detail).toBe("bad input");
  expect(httpResponseError({ error: "x".repeat(500) }, 500).message.length).toBeLessThan(260);
  expect(httpResponseError({ code: "provider_oauth_state_mismatch", error: "internal" }, 400).message)
    .toMatch(/^这段授权码不是这次登录的/);
  expect(httpResponseError({ code: "tokenswitch_provider_revision_conflict" }, 409).message)
    .toBe("这里的内容刚在别处改过。请刷新后再改。");
});

it.each(["<html>private</html>", "Bearer private", "api_key=private", "state=private", "code=private",
  "state mismatch: expected private, received other", "sk-private123456789012345", "refresh_token: private"])(
  "hides sensitive details and markup (%s)", (error) => {
    expect(httpResponseError({ error }, 500).message).not.toContain("private");
  },
);

it("handles empty gateway responses and offline fetch, preserving aborts", async () => {
  const offline = "连不上 Client，请检查网络后重试。";
  for (const status of [502, 503, 504]) expect(httpResponseError({}, status).message).toBe(offline);
  const abort = new DOMException("Aborted", "AbortError");
  vi.stubGlobal("fetch", vi.fn().mockRejectedValueOnce(new TypeError("Failed to fetch")).mockRejectedValueOnce(abort));
  await expect(jsonFetch("/web-api/context")).rejects.toThrow(offline);
  await expect(jsonFetch("/web-api/context")).rejects.toBe(abort);
});

it("names the other service only when available", () => {
  const body = { code: "tokenswitch_subscription_identity_conflict", error: "internal fingerprint" };
  expect(httpResponseError(body, 409).message).not.toContain("fingerprint");
  expect(httpResponseError({ ...body, details: { serviceName: "测试" } }, 409).message).toContain("「测试」");
});

it("uses the original reason for waiting and repair even outside the display limit", () => {
  const prefix = "please retry ".repeat(20);
  const waiting = httpResponseError({ error: prefix + "waiting for the Client control tunnel before restoring Shares" }, 409);
  expect(connectionError(waiting, i18n.t)).toBe(i18n.t("settings.share.clientTunnel.waiting"));
  const expired = httpResponseError({ error: prefix + "login session not found" }, 409);
  expect(repairError(expired, {} as ManagedAuthAccount)).toBe(i18n.t("accountRepair.expired"));
  expect(expired.message).toContain("…");
});

it("keeps meaningful, short plain text but discards HTML and callback credentials", async () => {
  vi.stubGlobal("fetch", vi.fn()
    .mockResolvedValueOnce(new Response("Error: invalid settings", { status: 422 }))
    .mockResolvedValueOnce(new Response("<!DOCTYPE html><title>private</title>", { status: 502 })));
  await expect(jsonFetch("/web-api/context")).rejects.toMatchObject({ message: "没有完成。服务器返回：invalid settings" });
  await expect(jsonFetch("/web-api/context")).rejects.toMatchObject({ message: "连不上 Client，请检查网络后重试。" });
  for (const detail of ["private#old", "authorization_code=private", "client_secret=private", "sk-private"]) {
    expect(httpResponseError({ error: detail }, 400).message).not.toContain("private");
  }
});

it.each([
  ["provider_oauth_account_missing", "", "登录完成了，但没拿到账号资料。请重新登录一次。"],
  ["provider_upstream_unavailable", "account_missing", "登录完成了，但没拿到账号资料。请重新登录一次。"],
  ["tokenswitch_provider_bundle_in_use", "in_flight", "还有请求没跑完。请稍后再删。"],
  ["tokenswitch_provider_bundle_in_use", "settlement_pending", "还有出租没有结束或结算。请先停止出租，等结算完再删。"],
  ["tokenswitch_provider_bundle_in_use", "share_changed", "这里的内容刚在别处改过。请刷新后再改。"],
  ["tokenswitch_provider_bundle_in_use", "multiple_services", "这个分享关联了多个服务，不能一起删除。"],
  ["tokenswitch_provider_bundle_in_use", "referenced", "这个服务还有分享在用，不能删除。"],
  ["tokenswitch_provider_in_use", "", "这个服务还有分享在用，不能删除。"],
  ["tokenswitch_provider_already_shared", "", "这个服务已经有分享了。请刷新页面。"],
  ["tokenswitch_provider_bundle_share_conflict", "share_changed", "这里的内容刚在别处改过。请刷新后再改。"],
  ["tokenswitch_share_must_be_paused", "", "分享正在使用中。请先暂停分享，再改。"],
  ["tokenswitch_subscription_identity_unverified", "", "这个账号的资料不全，还不能分享。请在服务里重新登录这个账号。"],
])("explains %s %s", (code, reason, expected) => {
  const error = httpResponseError({ code, details: { reason }, error: "internal" }, 409);
  expect.soft(error.message).toBe(expected);
  expect(repairError(error, {} as ManagedAuthAccount)).toBe(expected);
});

it.each([
  ["tokenswitch_provider_bundle_share_conflict", "media_permissions", "Media permissions were not applied"],
  ["tokenswitch_provider_bundle_share_conflict", "pause_unsupported", "Provider access cannot be paused separately"],
  ["tokenswitch_provider_bundle_share_conflict", "no_enabled_surface", "Provider Bundle has no enabled Surface"],
  ["tokenswitch_provider_bundle_share_conflict", "multiple_shares", "Provider Bundle is referenced by more than one Share"],
  ["tokenswitch_provider_bundle_share_conflict", "revision_required", "expectedConfigRevision is required"],
  ["tokenswitch_provider_bundle_in_use", "future", "Future cause"],
  ["tokenswitch_provider_revision_conflict", "", "expectedRevision is required when updating a Provider Bundle"],
  ["tokenswitch_share_revision_conflict", "", "cannot apply expectedConfigRevision to a new Share"],
  ["quota_revision_conflict", "", "The initialization operation has a different payload"],
])("keeps non-revision causes for %s %s", (code, reason, error) => {
  expect(httpResponseError({ code, details: { reason }, error }, 409).message)
    .toBe("没有完成。服务器返回：" + error);
});

it("only replaces the import reason when the server reports no credentials", () => {
  const code = "account_import_invalid";
  const reason = "Grok auth import requires a ~/.grok/auth.json entry with key/access_token or refresh_token";
  const error = httpResponseError({ code, error: reason, details: { reason, kind: "no_credentials" } }, 400);
  expect(error.message).toBe("这份内容里没有可用的登录信息。请粘贴完整的登录文件内容。");
  expect(error.detail).toBe(reason);
  expect(httpResponseError({ code, error: reason, details: { reason } }, 400).message)
    .toBe("无法导入账号。服务器返回：" + reason);
});

it("uses the import reason, falling back to the public error or guidance", () => {
  const code = "account_import_invalid";
  const error = "invalid signature";
  expect.soft(httpResponseError({ code, error, details: { reason: "missing refreshToken" } }, 400).message)
    .toBe("无法导入账号。服务器返回：missing refreshToken");
  expect.soft(httpResponseError({ code, error }, 400).message).toBe("无法导入账号。服务器返回：" + error);
  expect(httpResponseError({ code }, 400).message).toBe(i18n.t("operationError.badImport"));
  expect(httpResponseError({ code, details: { reason: "refreshToken=private" } }, 400).message)
    .toBe("无法导入账号。服务器返回的内容含敏感信息，没有显示。");
});

it.each(["status code: 400", "exit code: 1", "error code: 1234", "code=12345"])("allows %s", error => {
  expect(httpResponseError({ error }, 400).message).toBe("没有完成。服务器返回：" + error);
});

it.each(["code:  123456", "code=1234abc", "code=1234-private", "state=1234", "authorization_code=1234",
  "code: 400 Bearer private", "access_token=private"])("explains withheld credentials (%s)", error => {
  expect(httpResponseError({ error }, 400).message).toBe("没有完成。服务器返回的内容含敏感信息，没有显示。");
  expect(httpResponseError({ error }, 502).message).toContain("含敏感信息");
});

it.each(["zh", "zh-TW", "en", "ja"])("includes reason and save messages in %s", language => {
  for (const key of ["accountMissingAfterLogin", "hidden", "importFailed", "noCredentials", "editRevision", "shareEditRevision",
    "requestsRunning", "settlement", "multipleServices", "alreadyShared", "pauseShare", "bindingUsed", "bindingImmutable",
    "accountMismatch", "withHttp"]) {
    expect.soft(i18n.getResource(language, "translation", "operationError." + key), key).toMatch(/\S/);
  }
  for (const key of ["saveUncertain", "saveUncertainReadBack"]) {
    expect(i18n.getResource(language, "translation", "providerBundle." + key)).not.toContain("diagnostics");
  }
});

it.each([
  "provider_upstream_unavailable", "provider_oauth_flow_expired", "provider_reauthorization_mismatch",
  "provider_oauth_code_rejected", "tokenswitch_share_binding_integrity_failed", "BACKUP_CONTENT_INVALID",
  "BACKUP_BUSY", "BACKUP_NO_SPACE", "BACKUP_REJECTED", "BACKUP_VERSION_NEWER", "BACKUP_PASSWORD_OR_DAMAGED", "BACKUP_CLIENT_RENTED",
  "BACKUP_SHARES_RENTED", "workspace_leased", "SHARE_SUBDOMAIN_HAS_TENANTS",
])("retains safe diagnostics for %s", code => {
  expect(httpResponseError({ code, error: "specific reason" }, 409).message).toContain("specific reason");
  expect(httpResponseError({ code, error: "code=private" }, 409).message).not.toContain("private");
});

it("distinguishes share revision conflicts from unrelated save restrictions", () => {
  const code = "tokenswitch_provider_bundle_share_conflict";
  const changed = httpResponseError({ code, details: { reason: "share_changed" } }, 409);
  const denied = httpResponseError({ code, details: { reason: "pause_unsupported" } }, 409);
  expect(denied.message).not.toBe(changed.message);
});

it("does not describe every address refusal as a taken address", () => {
  const code = "SHARE_SUBDOMAIN_CONFLICT";
  const error = "client tunnel must be claimed first";
  expect(httpResponseError({ code, error }, 409).message).toBe("没有完成。服务器返回：" + error);
  expect(httpResponseError({ code, error: "share subdomain is already used by another share" }, 400).message)
    .toBe("这个地址前缀已被使用。请换一个。");
});

it.each(["provider_oauth_flow_expired", "provider_reauthorization_mismatch"])(
  "keeps the safe server explanation when repairing an account (%s)", code => {
    const account = { id: "sample" } as ManagedAuthAccount;
    const error = httpResponseError({ code, error: "session already consumed" }, 409);
    expect(repairError(error, account)).toContain("session already consumed");
    expect(repairError(httpResponseError({ code, error: "code=private" }, 409), account)).not.toContain("private");
  },
);

it("covers both password length limits and share restrictions", () => {
  expect.soft(httpResponseError({ code: "BACKUP_PASSWORD_LENGTH" }, 400).message).toContain("1024");
  expect.soft(httpResponseError({ code: "tokenswitch_account_identity_in_use" }, 409).message)
    .toBe("分享正在使用这个账号，不能更换账号身份或删除账号。");
  expect(httpResponseError({ code: "tokenswitch_codex_workspace_in_use", error: "workspace reserved" }, 409).message)
    .toContain("workspace reserved");
});

it.each([
  ["zh", "这个备份可能来自更新的 Client。请先升级这台，再试一次。", "磁盘空间或配额不够。请清理后再试。"],
  ["zh-TW", "這個備份可能來自較新的 Client。請先升級這台，再試一次。", "磁碟空間或配額不足。請清理後再試。"],
  ["en", "This backup may come from a newer version of Client. Upgrade Client on this machine and try again.", "There isn’t enough disk space or storage quota. Free up space and try again."],
  ["ja", "このバックアップは新しいバージョンの Client で作成された可能性があります。この端末の Client を更新してから、もう一度お試しください。", "ディスクの空き容量または割り当て容量が不足しています。不要なファイルを削除してから、もう一度お試しください。"],
])("gives recovery steps for backup version and disk space errors in %s", async (language, version, space) => {
  await i18n.changeLanguage(language);
  expect.soft(httpResponseError({ code: "BACKUP_VERSION_NEWER" }, 400).message).toBe(version);
  expect.soft(httpResponseError({ code: "BACKUP_NO_SPACE" }, 400).message).toBe(space);
});
