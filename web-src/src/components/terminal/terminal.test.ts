import { afterEach, describe, expect, it, vi } from "vitest";
import type { Terminal } from "@xterm/xterm";
import { adjust, center, constrain } from "./useWindowBounds";
import { terminalSelection } from "./terminalSelection";
import { copyText } from "@/lib/clipboard";

vi.mock("@/lib/clipboard", () => ({ copyText: vi.fn() }));
describe("terminal window", () => {
  const area = { x: 8, y: 8, width: 1200, height: 800 };
  it("centers a desktop window and fits the visible area above a phone keyboard", () => {
    expect(center(area)).toEqual({ x: 148, y: 128, width: 920, height: 560 });
    const phone = { x: 8, y: 70, width: 359, height: 210 };
    expect(center(phone)).toEqual(phone);
    expect(constrain(center(area), phone)).toEqual(phone);
    expect(constrain({ ...area, width: NaN }, area)).toEqual(center(area));
  });
  it.each(["n", "s", "e", "w", "ne", "nw", "se", "sw"])("anchors opposite edges when resizing %s", (edge) => {
    const start = center(area);
    for (const delta of [10000, -10000, 24]) {
      const next = adjust(start, area, edge, delta, delta);
      expect(constrain(next, area)).toEqual(next);
      expect(next.x + (edge.includes("w") ? next.width : 0)).toBe(
        start.x + (edge.includes("w") ? start.width : 0),
      );
      expect(next.y + (edge.includes("n") ? next.height : 0)).toBe(
        start.y + (edge.includes("n") ? start.height : 0),
      );
    }
  });
});
describe("terminal selection", () => {
  afterEach(() => {
    document.body.replaceChildren();
    vi.resetAllMocks();
  });
  function mount() {
    const host = document.createElement("div");
    const screen = document.createElement("div");
    screen.className = "xterm-screen";
    host.append(screen);
    document.body.append(host);
    const clearSelection = vi.fn(),
      notify = vi.fn();
    const term = {
      getSelection: () => "中文\ntext",
      clearSelection,
      focus: vi.fn(),
      attachCustomKeyEventHandler: vi.fn(),
    };
    const stop = terminalSelection(term as unknown as Terminal, host, () => true, notify);
    function select(pointerType = "mouse") {
      for (const name of ["pointerdown", "pointerup"])
        screen.dispatchEvent(
          Object.assign(new MouseEvent(name, { bubbles: true }), {
            isPrimary: true,
            pointerId: 1,
            pointerType,
          }),
        );
    }
    return { select, clearSelection, notify, stop };
  }
  it("copies once per mouse selection, never for a touch or after teardown", async () => {
    vi.mocked(copyText).mockResolvedValue(undefined);
    const { select, clearSelection, stop } = mount();
    select("touch");
    expect(copyText).not.toHaveBeenCalled();
    select();
    await Promise.resolve();
    select();
    await Promise.resolve();
    stop();
    select();
    expect(copyText).toHaveBeenCalledTimes(2);
    expect(copyText).toHaveBeenCalledWith("中文\ntext");
    expect(clearSelection).toHaveBeenCalledTimes(2);
  });
  it("preserves selection on denial and discards a late completion", async () => {
    const { select, clearSelection, notify, stop } = mount();
    vi.mocked(copyText).mockRejectedValueOnce(new Error("denied")).mockResolvedValueOnce(undefined);
    select();
    await Promise.resolve();
    expect(notify).toHaveBeenCalledWith(false);
    select();
    stop();
    await Promise.resolve();
    expect(clearSelection).not.toHaveBeenCalled();
    expect(notify).toHaveBeenCalledTimes(1);
  });
});
