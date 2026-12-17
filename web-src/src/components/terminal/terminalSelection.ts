import type { Terminal } from "@xterm/xterm";
import { copyText } from "@/lib/clipboard";

export function terminalSelection(
  term: Terminal,
  host: HTMLElement,
  auto: () => boolean,
  notify: (success: boolean) => void,
) {
  const lifetime = new AbortController();
  const signal = lifetime.signal;
  let gesture = 0,
    selecting = false,
    touch: number | undefined,
    lastY = 0;
  const cancel = () => {
    gesture++;
    selecting = false;
    touch = undefined;
  };
  async function copy() {
    const text = term.getSelection();
    if (!text) return;
    const generation = ++gesture;
    try {
      await copyText(text);
      if (generation !== gesture || signal.aborted) return;
      if (term.getSelection() === text) term.clearSelection();
      notify(true);
    } catch {
      if (generation === gesture && !signal.aborted) notify(false);
    } finally {
      if (generation === gesture && !signal.aborted && document.activeElement === document.body) term.focus();
    }
  }
  const screen = host.querySelector<HTMLElement>(".xterm-screen")!;
  screen.style.touchAction = "none";
  host.addEventListener(
    "pointerdown",
    (e) => {
      cancel();
      if (e.button !== 0 || !e.isPrimary || !screen.contains(e.target as Node)) return;
      if (e.pointerType === "touch") {
        touch = e.pointerId;
        lastY = e.clientY;
        return;
      }
      selecting = true;
    },
    { signal, capture: true },
  );
  host.addEventListener(
    "pointermove",
    (e) => {
      if (touch !== e.pointerId) return;
      const step = screen.clientHeight / term.rows;
      if (!step) return;
      const lines = Math.trunc((lastY - e.clientY) / step);
      if (lines) {
        lastY -= lines * step;
        term.scrollLines(lines);
        e.preventDefault();
        e.stopPropagation();
      }
    },
    { capture: true, signal },
  );
  // Handle touch scrolling once, without xterm's synthetic mouse selection.
  host.addEventListener(
    "touchmove",
    (e) => {
      if (touch != null && e.touches.length === 1) {
        e.preventDefault();
        e.stopPropagation();
      }
    },
    { passive: false, capture: true, signal },
  );
  window.addEventListener(
    "pointerup",
    (e) => {
      if (e.pointerId === touch) {
        touch = undefined;
        return;
      }
      if (!selecting || e.button !== 0 || e.pointerType === "touch") return;
      selecting = false;
      if (auto()) void copy();
    },
    { signal },
  );
  window.addEventListener("pointercancel", cancel, { signal });
  window.addEventListener("blur", cancel, { signal });
  term.attachCustomKeyEventHandler((e) => {
    const key = e.key.toLowerCase();
    const command = (e.ctrlKey && e.shiftKey) || e.metaKey;
    if (!command || e.altKey || e.isComposing) return true;
    if (key === "c") {
      if (e.type === "keydown") {
        e.preventDefault();
        if (!e.repeat) void copy();
      }
      return false;
    }
    // The native paste event lets xterm apply bracketed paste correctly.
    return key !== "v";
  });
  return () => {
    cancel();
    lifetime.abort();
  };
}
