import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { shareApi } from "@/lib/api/share";
import { RequestMeteringEvidencePanel } from "./RequestMeteringEvidencePanel";

const runtime = vi.hoisted(() => ({ invokeCommand: vi.fn() }));
vi.mock("@/lib/runtime", async importOriginal => ({ ...await importOriginal<typeof import("@/lib/runtime")>(), ...runtime }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const legacy = { requestId: "r", attempt: 1, chargeMode: "debited", meteringStatus: "observed", settledPicos: "1", operations: [], dimensions: [] };
const tool = { ...legacy, attempt: 2, meteringStatus: "conservative", settledPicos: "30000000000", grossPicos: "200000000000",
  absorbedPicos: "170000000000", fallbackPicos: "10000000000", quotedPicos: "200000000000" };
let container: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  runtime.invokeCommand.mockReset();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
});

it("renders the debit, owner loss and estimated portion alongside historical pico-USD amounts", async () => {
  runtime.invokeCommand.mockResolvedValue({ shareId: "s", requestId: "r", rows: [legacy, tool] });
  await act(async () => root.render(<RequestMeteringEvidencePanel shareId="s" requestId="r" />));
  const panel = container.querySelector("details")!;
  await act(async () => {
    panel.open = true;
    panel.dispatchEvent(new Event("toggle"));
  });
  for (const label of ["Debited from USD quota $0.000000000001", "Debited from USD quota $0.03",
    "Gross usage $0.20", "Covered by Share owner $0.17", "$0.01"]) {
    expect(container.textContent).toContain(label);
  }
});

it("rejects a receipt whose gross or fallback amount does not reconcile", async () => {
  for (const invalid of [{ absorbedPicos: "200000000000" }, { fallbackPicos: "200000000001" }]) {
    runtime.invokeCommand.mockResolvedValue({ shareId: "s", requestId: "r", rows: [{ ...tool, ...invalid }] });
    await expect(shareApi.requestMetering("s", "r")).rejects.toThrow("Invalid request metering response");
  }
});
