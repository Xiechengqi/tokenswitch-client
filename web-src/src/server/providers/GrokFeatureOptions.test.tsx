import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { providersApi } from "@/lib/api/providers";
import { GrokFeatureOptions } from "./GrokFeatureOptions";

const change = vi.fn();
let node: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
const render = async (providerId?: string) => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  node = document.createElement("div");
  document.body.appendChild(node);
  root = createRoot(node);
  await act(async () => {
    root.render(
      <GrokFeatureOptions
        providerId={providerId}
        values={{
          grokImageGenerationEnabled: true,
          grokImageEditEnabled: false,
          grokVideoGenerationEnabled: true,
        }}
        onChange={change}
      />,
    );
  });
};

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  change.mockClear();
  vi.restoreAllMocks();
});

it("keeps paid checks off for an unsaved provider", async () => {
  await render();
  expect(node.querySelector("details")).toBeNull();
  expect(node.querySelectorAll('button:not([role="switch"]):not([aria-label])')).toHaveLength(0);
});

it("distinguishes in-band failure, task acceptance and a voice check", async () => {
  const probe = vi.spyOn(providersApi, "testGrokMedia").mockImplementation(async (_, operation) => ({
    operation,
    ok: operation !== "image_generation",
    statusCode: 200,
    latencyMs: 17,
    bodyText: "private response",
    bodyTruncated: false,
  }));
  await render("saved");
  const status = () => node.querySelector('[role="status"]')?.textContent;
  const buttons = Array.from(node.querySelectorAll("button"));
  const media = buttons.filter((el) => el.textContent === i18n.t("endpointTest.testSpeed"));
  expect(probe).not.toHaveBeenCalled();
  await act(async () => media[0].click());
  expect(status()).toContain(i18n.t("grokOauth.checkFailed"));
  expect(status()).toContain("HTTP 200");
  await act(async () => media[1].click());
  expect(status()).toContain(i18n.t("grokOauth.videoAccepted"));
  const details = node.querySelector("details")!;
  expect(details.open).toBe(false);
  details.open = true;
  const speech = buttons.find((el) => el.textContent === i18n.t("grokOauth.tts_probe"))!;
  await act(async () => {
    speech.click();
    speech.click();
  });
  expect(probe).toHaveBeenCalledTimes(3);
  expect(probe).toHaveBeenLastCalledWith("saved", "tts_probe");
  expect(status()).toContain(i18n.t("grokOauth.checkPassed"));
  expect(node.textContent).not.toContain("private response");
  expect(change).not.toHaveBeenCalled();
});
