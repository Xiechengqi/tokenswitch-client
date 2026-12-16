import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { CodexFeatureOptions } from "./CodexFeatureOptions";

const testCodexImage = vi.hoisted(() => vi.fn());
vi.mock("@/lib/api/providers", () => ({ providersApi: { testCodexImage } }));

it.each(["images", "images-bridge", "chat"])("requires a separate confirmation for the saved provider and %s", async mode => {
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
  testCodexImage.mockReset()
    .mockResolvedValueOnce({ ...result, ticket: "once" })
    .mockResolvedValueOnce({ ...result, ok: true, preview: "data:image/png;base64,AA==" });
  try {
    await act(async () => render());
    expect(button("probe_" + mode)?.disabled).toBe(true);
    await act(async () => render("saved"));
    expect(button("probeRun")).toBeUndefined();
    await act(async () => button("probe_" + mode)!.click());
    expect(testCodexImage.mock.calls).toEqual([["saved",mode,undefined]]);
    expect(container.textContent).toContain(i18n.t("codexOauth.probeCost"));
    await act(async () => button("probeRun")!.click());
    expect(testCodexImage).toHaveBeenLastCalledWith("saved", mode, "once");
    expect(button("probeRun")).toBeUndefined();
    expect(container.querySelector("a[download]")).not.toBeNull();
    await act(async () => render("other"));
    expect(container.querySelector("a[download]")).toBeNull();
    expect(change).not.toHaveBeenCalled();
  } finally {
    await act(async () => root.unmount());
    container.remove();
  }
});
