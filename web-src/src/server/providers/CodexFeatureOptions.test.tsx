// @vitest-environment-options {"url":"https://client.router.test/"}
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { isRemoteWebMode } from "@/lib/api/auth";
import { setRouterApiToken, clearRouterSessionTokens } from "@/lib/routerAuth";
import { CodexFeatureOptions } from "./CodexFeatureOptions";

it.each(["images", "images-bridge", "chat"])("preflights and confirms %s through the authenticated Client tunnel", async mode => {
  expect(isRemoteWebMode()).toBe(true);
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const change = vi.fn();
  const render = (id?: string) => root.render(
    <CodexFeatureOptions providerId={id} onChange={change} values={{
      codexServiceTier: "standard", codexWebsocketEnabled: true,
      codexChatImageMode: "explicit", codexImagesApiEnabled: true,
    }} />,
  );
  const button = (key: string) => Array.from(container.querySelectorAll("button"))
    .find(el => el.textContent === i18n.t("codexOauth." + key));
  const result = { mode, model: "gpt-6.2-sol", imageModel: "gpt-image-2", evidence: "unknown", active: true };
  const fetch = vi.fn<typeof globalThis.fetch>()
    .mockResolvedValueOnce(Response.json({ ...result, ticket: "once" }))
    .mockResolvedValueOnce(Response.json({ ...result, ok: true, preview: "data:image/png;base64,AA==" }));
  vi.stubGlobal("fetch", fetch);
  setRouterApiToken("test-session");
  const checkRequest = (index: number, body: Record<string, string>) => {
    const [path, init] = fetch.mock.calls[index];
    expect(path).toBe("/web-api/invoke/test_codex_image");
    expect(init).toMatchObject({ method: "POST", cache: "no-store", mode: "same-origin" });
    expect(new Headers(init?.headers).get("authorization")).toBe("Bearer test-session");
    expect(JSON.parse(String(init?.body))).toEqual(body);
  };
  try {
    await act(async () => render());
    expect(button("probe_" + mode)?.disabled).toBe(true);
    await act(async () => render("saved"));
    expect(button("probeRun")).toBeUndefined();
    await act(async () => button("probe_" + mode)!.click());
    expect(fetch).toHaveBeenCalledTimes(1);
    checkRequest(0, { providerId: "saved", mode });
    expect(container.textContent).toContain(i18n.t("codexOauth.probeCost"));
    await act(async () => button("probeRun")!.click());
    expect(fetch).toHaveBeenCalledTimes(2);
    checkRequest(1, { providerId: "saved", mode, ticket: "once" });
    expect(button("probeRun")).toBeUndefined();
    expect(container.querySelector("a[download]")).not.toBeNull();
    await act(async () => render("other"));
    expect(container.querySelector("a[download]")).toBeNull();
    expect(change).not.toHaveBeenCalled();
  } finally {
    clearRouterSessionTokens();
    vi.unstubAllGlobals();
    await act(async () => root.unmount());
    container.remove();
  }
});
