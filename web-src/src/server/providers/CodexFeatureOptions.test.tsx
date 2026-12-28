// @vitest-environment-options {"url":"https://client.router.test/"}
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { isRemoteWebMode } from "@/lib/api/auth";
import { setRouterApiToken, clearRouterSessionTokens } from "@/lib/routerAuth";
import { CodexFeatureOptions } from "./CodexFeatureOptions";
import { shareImageTestUrl } from "./CodexImageTests";

const t = (key: string) => i18n.t("codexOauth." + key);
const guarded = {
  mode: "chat",
  model: "gpt-6.2-sol",
  imageModel: "gpt-image-2",
  evidence: "unknown",
  active: true,
};
const menu = { models: ["gpt-5.6-luna", "gpt-6.2-sol"], preferred: "gpt-6.2-sol" };
const response = (value: unknown, status = 200) => Response.json(value, { status });
const fetchSpy = vi.fn<typeof globalThis.fetch>();
const change = vi.fn();
let root: ReturnType<typeof createRoot>;
let container: HTMLDivElement;
const button = (key: string) =>
  Array.from(container.querySelectorAll("button")).find((el) => el.textContent === t(key));
const click = async (key: string) => act(async () => button(key)!.click());
const modeButton = (mode: string) =>
  Array.from(container.querySelectorAll<HTMLButtonElement>(".image-mode")).find((el) =>
    el.textContent?.includes(t("probe_" + mode)),
  )!;
const choose = (mode: string) => act(async () => modeButton(mode).click());
const render = (opts: { id?: string; dirty?: boolean; fixedModel?: string; revision?: number;
  websocket?: boolean; upstream?: boolean } = {}) =>
  act(async () => {
    if (!container) {
      Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
      container = document.createElement("div");
      document.body.appendChild(container);
      root = createRoot(container);
      vi.stubGlobal("fetch", fetchSpy);
      setRouterApiToken("test-session");
    }
    root.render(
      <CodexFeatureOptions
        providerId={opts.id}
        revision={opts.revision ?? 7}
        dirty={opts.dirty}
        fixedModel={opts.fixedModel}
        shareId="test/share"
        driverModels={[
          "gpt-6.2-sol",
          "gpt-5.6-luna",
          "gpt-5.6-luna",
          "gpt-image-2",
          "gpt-5.6-luna@low",
        ]}
        onChange={change}
        values={{
          codexServiceTier: "standard",
          codexWebsocketEnabled: opts.websocket ?? true,
          codexUpstreamWebsocketEnabled: opts.upstream ?? false,
          codexChatImageMode: "auto",
          codexImagesApiEnabled: true,
        }}
      />,
    );
  });
const checkRequest = (index: number, body: object, command = "test_codex_image") => {
  const [path, init] = fetchSpy.mock.calls[index];
  expect(path).toBe("/web-api/invoke/" + command);
  expect(init).toMatchObject({ method: "POST", cache: "no-store", mode: "same-origin" });
  expect(new Headers(init?.headers).get("authorization")).toBe("Bearer test-session");
  expect(JSON.parse(String(init?.body))).toEqual({ providerId: "saved", expectedRevision: 7, ...body });
};

afterEach(async () => {
  if (container) {
    await act(async () => root.unmount());
    container.remove();
    container = undefined!;
  }
  clearRouterSessionTokens();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  fetchSpy.mockReset();
  change.mockReset();
});

it("keeps the end-to-end connection subordinate to Responses WebSocket", async () => {
  const toggle = () =>
    container.querySelector<HTMLButtonElement>('[role="switch"][id$="-codexUpstreamWebsocketEnabled"]')!;
  await render();
  expect(toggle().getAttribute("aria-checked")).toBe("false");
  expect(toggle().disabled).toBe(false);
  await act(async () => toggle().click());
  expect(change.mock.calls).toEqual([["codexUpstreamWebsocketEnabled", true]]);
  change.mockReset();
  await render({ websocket: false, upstream: true });
  expect(toggle().getAttribute("aria-checked")).toBe("false");
  expect(toggle().disabled).toBe(true);
  await act(async () => toggle().click());
  expect(change).not.toHaveBeenCalled();
  await render({ upstream: true });
  expect(toggle().getAttribute("aria-checked")).toBe("true");
});

it.each(["images", "images-bridge", "chat"])(
  "preflights and confirms %s through the authenticated Client tunnel",
  async (mode) => {
    expect(isRemoteWebMode()).toBe(true);
    const result = { ...guarded, mode, model: mode === "images" ? "gpt-image-2" : "gpt-6.2-sol" };
    const offset = mode === "chat" ? 1 : 0;
    if (offset) fetchSpy.mockResolvedValueOnce(response(menu));
    fetchSpy.mockResolvedValueOnce(response({ ...result, ticket: "once" })).mockResolvedValueOnce(
      response({
        ...result,
        ok: true,
        evidence: "supported",
        evidenceRemainingMs: 100000,
        routerUrl: "https://router.test/",
        preview: "data:image/png;base64,AA==",
        status: 200,
        latencyMs: 13907,
        width: 1254,
        height: 1254,
        format: "png",
        specMismatch: true,
        requestedSize: "1024x1024",
        requestId: "req_123",
      }),
    );
    await render();
    expect(modeButton(mode).disabled).toBe(true);
    await render({ id: "saved", dirty: true });
    expect(modeButton(mode).disabled).toBe(true);
    await render({ id: "saved" });
    await choose(mode);
    if (offset) checkRequest(0, { forceRefresh: false }, "get_codex_image_models");
    expect(button("probeRun")).toBeUndefined();
    await click("check");
    const model = offset ? { chatModel: result.model } : {};
    expect(fetchSpy).toHaveBeenCalledTimes(1 + offset);
    checkRequest(offset, { mode, ...model });
    expect(container.textContent).toContain(t("probeCost"));
    const confirm = button("probeRun")!;
    await act(async () => {
      confirm.click();
      confirm.click();
    });
    expect(fetchSpy).toHaveBeenCalledTimes(2 + offset);
    checkRequest(offset + 1, { mode, ...model, ticket: "once" });
    expect(button("probeRun")).toBeUndefined();
    expect(container.querySelector("a[download]")).not.toBeNull();
    expect(container.textContent).toContain("1254 × 1254");
    expect(container.textContent).toContain("1024 × 1024");
    expect(container.textContent).toContain("13.9");
    expect(container.querySelector("details:not([open])")?.textContent).toContain("req_123");
    const link = container.querySelector<HTMLAnchorElement>("a[target='_blank']");
    if (offset) {
      const dest = new URL(link!.href);
      expect(Object.fromEntries(dest.searchParams)).toEqual({
        tab: "mine",
        focusKind: "share",
        action: "connect",
        focusId: "test/share",
        imageTest: "auto",
        chatModel: "gpt-6.2-sol",
        imageProvider: "saved",
      });
      expect(link?.rel).toContain("noreferrer");
    } else expect(link).toBeNull();
    await render({ id: "other" });
    expect(container.querySelector("a[download]")).toBeNull();
    expect(container.querySelector("a[target='_blank']")).toBeNull();
    expect(container.textContent).not.toContain(t("sharePending"));
    expect(change).not.toHaveBeenCalled();
  },
);

it("requires an explicit alternate model when the default is missing and keeps the choice out of settings", async () => {
  fetchSpy
    .mockResolvedValueOnce(response({ ...menu, models: ["gpt-5.6-luna"] }))
    .mockResolvedValueOnce(response({ ...guarded, model: "gpt-5.6-luna", ticket: "two" }))
    .mockResolvedValueOnce(
      response({
        ...guarded,
        model: "gpt-5.6-luna",
        ok: false,
        error: "missing_final_image",
        status: 200,
        evidence: "supported",
        evidenceRemainingMs: 50000,
        routerUrl: "https://router.test/",
      }),
    );
  await render({ id: "saved" });
  await choose("chat");
  expect(button("check")!.disabled).toBe(true);
  const field = container.querySelector<HTMLSelectElement>(".image-tests select")!;
  await act(async () => {
    field.value = "gpt-5.6-luna";
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click("check");
  await click("probeRun");
  checkRequest(2, { mode: "chat", chatModel: "gpt-5.6-luna", ticket: "two" });
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(t("noImage"));
  expect(container.querySelector("a[download]")).toBeNull();
  expect(container.querySelector("a[target='_blank']")).toBeNull();
  expect(container.textContent).not.toContain(t("sharePending"));
  expect(change).not.toHaveBeenCalled();
});

it.each([
  [400, "missing_final_image", undefined, "rejected"],
  [400, "unsupported_parameter", "max_tool_calls", "unsupportedParam"],
  [422, "invalid_request_error", "tools[0].quality", "rejected"],
  [429, "rate_limit_exceeded", undefined, "imageRateLimited"],
  [502, "image_request_failed", undefined, "probeFailed"],
] as const)("explains HTTP %s (%s) separately from a text-only result", async (status, error, param, label) => {
  fetchSpy
    .mockResolvedValueOnce(response(menu))
    .mockResolvedValueOnce(response({ ...guarded, ticket: "once" }))
    .mockResolvedValueOnce(
      response({
        ...guarded,
        ok: false,
        status,
        error,
        param,
        requestId: "req_image_test_example",
        latencyMs: 400,
      }),
    );
  await render({ id: "saved" });
  await choose("chat");
  await click("check");
  await click("probeRun");
  const message = container.querySelector('[role="alert"]')?.textContent;
  expect(message).toContain(t(label));
  expect(message).not.toContain(t("noImage"));
  const details = container.querySelector("details")?.textContent;
  expect(details).toContain("HTTP " + status);
  expect(details).toContain("req_image_test_example");
  expect(details).not.toContain("missing_final_image");
  if (param) expect(details).toContain(param);
  expect(container.querySelector("a[download]")).toBeNull();
  expect(button("probeRun")).toBeUndefined();
});

it("does not enable generation after a failed catalog read, stale ticket or changed settings", async () => {
  vi.useFakeTimers();
  fetchSpy
    .mockResolvedValueOnce(response({ error: "not ready" }, 502))
    .mockResolvedValueOnce(response(menu))
    .mockResolvedValueOnce(
      response({ ...guarded, model: "gpt-5.6-luna", ticket: "temporary", ticketTtlMs: 120000 }),
    )
    .mockResolvedValueOnce(response({ ...guarded, model: "gpt-5.6-luna", ticket: "new" }));
  const props = { id: "saved", fixedModel: "gpt-5.6-luna" };
  await render(props);
  await choose("chat");
  expect(button("check")!.disabled).toBe(true);
  expect(container.textContent).toContain(t("catalogFailed"));
  await click("refresh");
  checkRequest(1, { forceRefresh: true }, "get_codex_image_models");
  expect(container.querySelector<HTMLSelectElement>(".image-tests select")!.disabled).toBe(true);
  await click("check");
  expect(button("probeRun")).toBeDefined();
  await act(async () => {
    vi.advanceTimersByTime(120001);
  });
  expect(container.textContent).toContain(t("expired"));
  expect(button("probeRun")).toBeUndefined();
  await click("recheck");
  await render({ ...props, revision: 8 });
  expect(button("probeRun")).toBeUndefined();
  expect(fetchSpy).toHaveBeenCalledTimes(4);
});

it("discards confirmation when leaving the selected mode and never renders raw upstream errors", async () => {
  fetchSpy
    .mockResolvedValueOnce(response({ ...guarded, mode: "images-bridge", ticket: "temporary" }))
    .mockResolvedValueOnce(response({ error: "arbitrary private diagnostic" }, 502));
  await render({ id: "saved" });
  await click("check");
  expect(button("probeRun")).toBeDefined();
  await choose("images");
  await choose("images-bridge");
  expect(button("probeRun")).toBeUndefined();
  await click("check");
  expect(container.textContent).toContain(t("checkFailed"));
  expect(container.textContent).not.toContain("private diagnostic");
});

it("rejects unsafe Router origins and discards private query strings", () => {
  for (const url of ["javascript:alert(1)", "https://user:pw@router.test/", "relative", ""]) {
    expect(shareImageTestUrl(url, "s", "p", "m")).toBeUndefined();
  }
  expect(shareImageTestUrl("https://router.test/?key=private#data", "s", "p", "m")).not.toContain(
    "private",
  );
});

it("keeps automatic Share testing available when the native evidence expires", async () => {
  vi.useFakeTimers();
  fetchSpy
    .mockResolvedValueOnce(response(menu))
    .mockResolvedValueOnce(
      response({ ...guarded, evidence: "unsupported", evidenceRemainingMs: 12000 }),
    )
    .mockResolvedValueOnce(
      response({
        ...guarded,
        evidence: "supported",
        evidenceRemainingMs: 20000,
        routerUrl: "https://router.test/",
        ticket: "once",
      }),
    );
  await render({ id: "saved" });
  await choose("chat");
  await click("check");
  expect(container.textContent).toContain(t("evidence_unsupported"));
  expect(button("probeRun")).toBeUndefined();
  await act(async () => {
    vi.advanceTimersByTime(13000);
  });
  await click("recheck");
  expect(container.querySelector("a[target='_blank']")).not.toBeNull();
  await act(async () => {
    vi.advanceTimersByTime(21000);
  });
  const link = container.querySelector<HTMLAnchorElement>("a[target='_blank']")!;
  expect(new URL(link.href).searchParams.get("imageTest")).toBe("auto");
  expect(container.querySelector<HTMLOptionElement>(".image-tests option[value=auto]")?.disabled).toBe(false);
  expect(button("probeRun")).toBeUndefined();
});

it("keeps a successful preview while comparing modes and clears it on a draft change", async () => {
  fetchSpy
    .mockResolvedValueOnce(response({ ...guarded, mode: "images-bridge", ticket: "one" }))
    .mockResolvedValueOnce(
      response({
        ...guarded,
        mode: "images-bridge",
        ok: true,
        preview: "data:image/png;base64,AA==",
        width: 1254,
        height: 1254,
        requestedSize: "1024x1024",
      }),
    );
  await render({ id: "saved" });
  expect(
    Array.from(container.querySelectorAll("datalist option"), (option) => option.getAttribute("value")),
  ).toEqual(["gpt-6.2-sol", "gpt-5.6-luna"]);
  await click("check");
  await click("probeRun");
  await choose("images");
  expect(container.querySelector("a[download]")).toBeNull();
  await choose("images-bridge");
  expect(container.querySelector("a[download]")).not.toBeNull();
  expect(fetchSpy).toHaveBeenCalledTimes(2);
  await render({ id: "saved", dirty: true });
  await render({ id: "saved" });
  expect(container.querySelector("a[download]")).toBeNull();
});

it("does not suggest a Share handoff after a successful chat-only 2.6 diagnostic", async () => {
  const imageModel = "gpt-image-2.6-sunburst";
  const diagnostic = { ...guarded, imageModel };
  fetchSpy
    .mockResolvedValueOnce(response(menu))
    .mockResolvedValueOnce(response({ ...diagnostic, ticket: "one" }))
    .mockResolvedValueOnce(
      response({
        ...diagnostic,
        ok: true,
        status: 200,
        evidence: "supported",
        evidenceRemainingMs: 100000,
        routerUrl: "https://router.test/",
        preview: "data:image/png;base64,AA==",
      }),
    );
  await render({ id: "saved" });
  await choose("chat");
  const field = Array.from(container.querySelectorAll<HTMLSelectElement>(".image-tests select"))
    .find((select) => select.value === guarded.imageModel)!;
  await act(async () => {
    field.value = imageModel;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click("check");
  await click("probeRun");
  checkRequest(2, { mode: "chat", imageModel, chatModel: menu.preferred, ticket: "one" });
  expect(container.querySelector("a[download]")).not.toBeNull();
  expect(container.textContent).toContain(t("probeOnly"));
  expect(container.textContent).not.toContain(t("sharePending"));
  expect(container.textContent).not.toContain(t("noShare"));
  expect(container.querySelector("a[target='_blank']")).toBeNull();
});

it("binds an explicit 2.6 diagnostic to the chosen image model and invalidates its ticket on change", async () => {
  const imageModel = "gpt-image-2.6-flare";
  fetchSpy.mockResolvedValueOnce(response({ ...guarded, mode: "images", model: imageModel, imageModel, ticket: "one" }));
  await render({ id: "saved" });
  await choose("images");
  const field = container.querySelector<HTMLSelectElement>(".image-tests select")!;
  const select = (id: string) => act(async () => {
    field.value = id;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await select(imageModel);
  await click("check");
  checkRequest(0, { mode: "images", imageModel });
  expect(button("probeRun")).toBeDefined();
  await select("gpt-image-2.6-sunburst");
  expect(button("probeRun")).toBeUndefined();
  expect(fetchSpy).toHaveBeenCalledTimes(1);
});

it("offers a Share confirmation before charging locally and never leaks the diagnostic ticket", async () => {
  fetchSpy.mockResolvedValueOnce(response({
    ...guarded, mode:"images-bridge", routerUrl:"https://router.test/private?key=hidden", ticket:"private-ticket",
  }));
  await render({id:"saved"});
  await click("check");
  const link = () => new URL(container.querySelector<HTMLAnchorElement>("a[target='_blank']")!.href);
  expect(link().searchParams.get("imageTest")).toBe("generate");
  expect(link().searchParams.get("imageTransport")).toBe("images-bridge");
  expect(link().searchParams.has("chatModel")).toBe(false);
  expect(link().toString()).not.toContain("private");
  expect(button("probeRun")).toBeUndefined();
  const changeTarget = async (option:string) => act(async () => {
    const select = container.querySelector<HTMLOptionElement>('.image-tests option[value="'+option+'"]')!.parentElement as HTMLSelectElement;
    select.value = option;
    select.dispatchEvent(new Event("change",{bubbles:true}));
  });
  await changeTarget("edit");
  expect(link().searchParams.get("imageTest")).toBe("edit");
  await changeTarget("local");
  expect(button("probeRun")).toBeDefined();
  expect(container.textContent).toContain(t("localNote"));
  expect(fetchSpy).toHaveBeenCalledTimes(1);
});

it("loads local history only on demand without issuing a test", async () => {
  fetchSpy.mockResolvedValueOnce(response({history:[{requestId:"req_local",time:1,http:200,mode:"chat",status:"completed",imageModel:"gpt-image-2"}]}));
  await render({id:"saved"});
  await click("history");
  checkRequest(0,{historyOnly:true},"get_codex_image_models");
  expect(container.textContent).toContain("req_local");
  expect(fetchSpy).toHaveBeenCalledTimes(1);
});
