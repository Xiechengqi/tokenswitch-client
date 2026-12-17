import { useState, useEffect, useRef, type PointerEvent } from "react";
export type Rect = { x: number; y: number; width: number; height: number };
export function workArea(reserve = 0): Rect {
  const v = window.visualViewport;
  const height = v?.height || window.innerHeight;
  return {
    x: (v?.offsetLeft || 0) + 8,
    y: (v?.offsetTop || 0) + 8,
    width: Math.max(1, (v?.width || window.innerWidth) - 16),
    height: Math.max(1, height - 16 - (height >= 440 ? reserve : 0)),
  };
}
export function center(area: Rect) {
  const width = area.width < 640 ? area.width : Math.min(920, area.width * 0.94);
  const height =
    area.width < 640 ? area.height : Math.min(560, area.height, Math.max(280, area.height * 0.94));
  return { width, height, x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2 };
}
const limit = (n: number, min: number, max: number) => Math.min(max, Math.max(min, n));
export function constrain(rect: Rect, area: Rect) {
  if (!rect || ![rect.x, rect.y, rect.width, rect.height].every(Number.isFinite)) return center(area);
  const width = limit(rect.width, 480, area.width),
    height = limit(rect.height, 280, area.height);
  return {
    width,
    height,
    x: limit(rect.x, area.x, area.x + area.width - width),
    y: limit(rect.y, area.y, area.y + area.height - height),
  };
}
export function adjust(start: Rect, area: Rect, edge: string, dx: number, dy: number) {
  if (!edge) return constrain({ ...start, x: start.x + dx, y: start.y + dy }, area);
  const right = start.x + start.width,
    bottom = start.y + start.height;
  const x = edge.includes("w") ? limit(start.x + dx, area.x, right - Math.min(480, area.width)) : start.x;
  const y = edge.includes("n") ? limit(start.y + dy, area.y, bottom - Math.min(280, area.height)) : start.y;
  return {
    x,
    y,
    width: edge.includes("e") ? limit(start.width + dx, 480, area.x + area.width - x) : right - x,
    height: edge.includes("s") ? limit(start.height + dy, 280, area.y + area.height - y) : bottom - y,
  };
}
export function useWindowBounds(
  saved: Rect | undefined,
  save: (rect: Rect) => void,
  disabled: boolean,
  reserve = 0,
) {
  const [area, setArea] = useState(() => workArea(reserve));
  const [preview, setPreview] = useState<Rect>();
  const rect = preview ?? (saved ? constrain(saved, area) : center(area));
  const stop = useRef<((cancel: boolean) => void) | null>(null);
  useEffect(() => {
    const update = () => {
      stop.current?.(false);
      setArea(workArea(reserve));
    };
    update();
    const v = window.visualViewport;
    window.addEventListener("resize", update);
    v?.addEventListener("resize", update);
    v?.addEventListener("scroll", update);
    return () => {
      stop.current?.(true);
      window.removeEventListener("resize", update);
      v?.removeEventListener("resize", update);
      v?.removeEventListener("scroll", update);
    };
  }, [reserve]);
  useEffect(() => {
    if (disabled) stop.current?.(false);
  }, [disabled]);
  function begin(e: PointerEvent<HTMLElement>, edge = "") {
    if (
      disabled ||
      stop.current ||
      !e.isPrimary ||
      e.button !== 0 ||
      (e.target as Element).closest("button,input,a,[data-no-drag]")
    )
      return;
    e.preventDefault();
    const handle = e.currentTarget,
      id = e.pointerId;
    handle.setPointerCapture(id);
    let next = rect,
      frame = 0;
    function move(ev: globalThis.PointerEvent) {
      if (ev.pointerId !== id) return;
      next = adjust(rect, area, edge, ev.clientX - e.clientX, ev.clientY - e.clientY);
      if (!frame)
        frame = requestAnimationFrame(() => {
          frame = 0;
          setPreview(next);
        });
    }
    function end(ev: globalThis.PointerEvent) {
      if (ev.pointerId === id) finish(ev.type === "pointercancel");
    }
    function blur() {
      finish(false);
    }
    function key(ev: KeyboardEvent) {
      if (ev.key === "Escape") {
        ev.stopImmediatePropagation();
        ev.preventDefault();
        finish(true);
      }
    }
    function finish(cancel: boolean) {
      stop.current = null;
      cancelAnimationFrame(frame);
      handle.removeEventListener("pointermove", move);
      for (const name of ["pointerup", "pointercancel", "lostpointercapture"] as const)
        handle.removeEventListener(name, end);
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("blur", blur);
      if (handle.hasPointerCapture(id)) handle.releasePointerCapture(id);
      setPreview(undefined);
      if (!cancel && next !== rect) save(next);
    }
    stop.current = finish;
    handle.addEventListener("pointermove", move);
    for (const name of ["pointerup", "pointercancel", "lostpointercapture"] as const)
      handle.addEventListener(name, end);
    window.addEventListener("keydown", key, true);
    window.addEventListener("blur", blur);
  }
  const handles = disabled
    ? null
    : ["n", "s", "w", "e", "nw", "ne", "sw", "se"].map((edge) => {
        const corner = edge.length === 2;
        return (
          <div
            key={edge}
            data-resize={edge}
            aria-hidden="true"
            onPointerDown={(e) => begin(e, edge)}
            style={{
              position: "absolute",
              zIndex: 10,
              touchAction: "none",
              cursor: edge + "-resize",
              top: edge.includes("n") ? 0 : edge.includes("s") ? undefined : 14,
              bottom: edge.includes("s") ? 0 : edge.includes("n") ? undefined : 14,
              left: edge.includes("w") ? 0 : edge.includes("e") ? undefined : 14,
              right: edge.includes("e") ? 0 : edge.includes("w") ? undefined : 14,
              width: corner ? 14 : edge === "e" || edge === "w" ? 6 : undefined,
              height: corner ? 14 : edge === "n" || edge === "s" ? 6 : undefined,
            }}
          />
        );
      });
  return { area, rect, handles, begin };
}
