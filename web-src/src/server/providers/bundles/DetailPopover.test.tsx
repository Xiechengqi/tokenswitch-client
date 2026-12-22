import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { DetailPopover } from "./DetailPopover";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

it("keeps hover help open across the gap, allows pinning and dismisses after a later hover", async () => {
  vi.useFakeTimers();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  try {
    await act(async () => root.render(<DetailPopover label="Details">Model</DetailPopover>));
    const button = host.querySelector("button")!;
    const panel = () => document.querySelector<HTMLElement>("[data-policy-detail]");
    const pointer = async (element: Element, type: string, delay: number) => {
      await act(async () => {
        element.dispatchEvent(new PointerEvent(type, { pointerType: "mouse", bubbles: true }));
        vi.advanceTimersByTime(delay);
      });
    };
    expect(panel()).toBeNull();
    await pointer(button, "pointerover", 250);
    expect(panel()?.textContent).toBe("Model");
    await pointer(button, "pointerout", 100);
    await pointer(panel()!, "pointerover", 300);
    expect(panel()).not.toBeNull();
    await act(async () => button.click());
    await pointer(panel()!, "pointerout", 300);
    expect(panel()?.dataset.policyDetail).toBe("pinned");
    await act(async () => button.click());
    expect(panel()).toBeNull();
    await act(async () => button.focus());
    await pointer(button, "pointerover", 250);
    expect(panel()).not.toBeNull();
    await pointer(button, "pointerout", 300);
    expect(panel()).toBeNull();
  } finally {
    await act(async () => root.unmount());
    vi.useRealTimers();
    host.remove();
  }
});
