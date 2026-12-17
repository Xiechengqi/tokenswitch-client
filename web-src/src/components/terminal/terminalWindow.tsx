import { useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Contrast, Maximize2, Minimize2, Minus, Pin, RotateCcw, TerminalSquare, X } from "lucide-react";
import { useWindowBounds, workArea, type Rect } from "./useWindowBounds";
import { embeddedParentOrigin } from "@/lib/embeddedAuth";
import "./terminal.css";

const layoutKey = "tokenswitch.terminal.window.v1";
const prefsKey = "tokenswitch.terminal.preferences.v1";
type Layout = { rect?: Rect; ratio?: { x: number; y: number }; pinned: boolean; maximized: boolean };
function readLayout(): Layout {
  try {
    const value = JSON.parse(sessionStorage.getItem(layoutKey) || "{}");
    return {
      rect: value.rect,
      ratio: value.ratio,
      pinned: value.pinned === true,
      maximized: value.maximized === true,
    };
  } catch {
    return { pinned: false, maximized: false };
  }
}
function readPrefs() {
  let data: Record<string, unknown> = {};
  try {
    data = JSON.parse(localStorage.getItem(prefsKey) || "{}") || {};
  } catch {
    /* storage disabled */
  }
  return {
    opacity:
      typeof data.opacity === "number" && data.opacity >= 40 && data.opacity <= 100 ? data.opacity : 85,
    autoCopy: data.autoCopy !== false,
    light: data.light === true,
    shortcuts: data.shortcuts !== false,
    font: typeof data.font === "number" && data.font >= 12 && data.font <= 20 ? data.font : 0,
  };
}
export function useTerminalPrefs() {
  const [prefs, set] = useState(readPrefs);
  useEffect(() => {
    function sync(e: StorageEvent) {
      if (!e.key || e.key === prefsKey) set(readPrefs());
    }
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, []);
  return {
    prefs,
    update: (change: Partial<typeof prefs>) => {
      const next = { ...prefs, ...change };
      set(next);
      try {
        localStorage.setItem(prefsKey, JSON.stringify(next));
      } catch {
        /* in-memory fallback */
      }
    },
  };
}
export type WindowProps = {
  bare?: boolean;
  minimized?: boolean;
  onMinimize?: (value: boolean) => void;
  onClose?: () => void;
};
type Props = WindowProps &
  ReturnType<typeof useTerminalPrefs> & {
    children: ReactNode;
    status: string;
    live: boolean;
    end: () => void;
    focus: () => void;
    onVisible: (shown: boolean) => void;
  };
export function TerminalWindow({
  bare,
  minimized,
  onMinimize,
  onClose,
  children,
  status,
  live,
  end,
  focus,
  onVisible,
  prefs,
  update,
}: Props) {
  const { t } = useTranslation();
  const [layout, set] = useState(readLayout);
  const [settings, show] = useState(false);
  const [hosted, setHosted] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const bounds = workArea();
  const saved =
    layout.rect && layout.ratio
      ? {
          ...layout.rect,
          x: bounds.x + layout.ratio.x * Math.max(0, bounds.width - layout.rect.width),
          y: bounds.y + layout.ratio.y * Math.max(0, bounds.height - layout.rect.height),
        }
      : layout.rect;
  const { rect, area, handles, begin } = useWindowBounds(
    saved,
    (r) =>
      set((l) => ({
        ...l,
        rect: r,
        ratio: {
          x: (r.x - bounds.x) / Math.max(1, bounds.width - r.width),
          y: (r.y - bounds.y) / Math.max(1, bounds.height - r.height),
        },
      })),
    !!(bare || minimized || layout.maximized),
  );
  const box = layout.maximized ? area : rect;
  const maximize = () => set((l) => ({ ...l, maximized: !l.maximized }));
  useEffect(() => {
    if (!bare)
      try {
        sessionStorage.setItem(layoutKey, JSON.stringify(layout));
      } catch {
        /* optional */
      }
  }, [layout, bare]);
  useEffect(() => {
    if (!bare) return;
    const origin = embeddedParentOrigin();
    document.documentElement.classList.add("ts-terminal-frame");
    const message = (e: MessageEvent) => {
      if (!origin || e.source !== window.parent || e.origin !== origin) return;
      if (e.data?.type === "ts-terminal-options") show((v) => !v);
      if (e.data?.type === "ts-terminal-visible" && typeof e.data.visible === "boolean") {
        setHosted(true);
        if (!e.data.visible) show(false);
        onVisible(e.data.visible);
      }
    };
    window.addEventListener("message", message);
    if (origin) window.parent.postMessage({ type: "ts-terminal-ready" }, origin);
    return () => {
      document.documentElement.classList.remove("ts-terminal-frame");
      window.removeEventListener("message", message);
    };
  }, [bare, onVisible]);
  useEffect(() => {
    if (minimized) {
      show(false);
      return;
    }
    function outside(e: PointerEvent) {
      if (!(e.target instanceof Element)) return;
      if (!e.target.closest("[data-term-settings]")) show(false);
      if (
        !bare &&
        !layout.pinned &&
        !root.current?.contains(e.target) &&
        !e.target.closest('[data-terminal-launch],[role="dialog"],[role="alertdialog"]')
      )
        onMinimize?.(true);
    }
    document.addEventListener("pointerdown", outside, true);
    return () => document.removeEventListener("pointerdown", outside, true);
  }, [minimized, layout.pinned, bare, onMinimize]);
  function control(key: string, icon: ReactNode, run: () => void, pressed?: boolean) {
    return (
      <button
        type="button"
        title={t(key)}
        aria-label={t(key)}
        aria-pressed={pressed}
        onClick={(e) => {
          run();
          if (e.detail && !["terminal.options", "terminal.minimize", "common.close"].includes(key)) focus();
        }}
      >
        {icon}
      </button>
    );
  }
  const options = (
    <span data-term-settings>
      {control("terminal.options", <Contrast />, () => show(!settings), settings)}
    </span>
  );
  return (
    <>
      <div
        ref={root}
        className={"ts-terminal" + (bare ? " bare" : "")}
        role={bare ? undefined : "dialog"}
        aria-label={t("terminal.title")}
        aria-hidden={!!minimized}
        style={{
          ...(!bare && {
            left: box.x,
            top: box.y,
            width: box.width,
            height: box.height,
            visibility: minimized ? "hidden" : "visible",
          }),
          backgroundColor:
            "rgba(" + (prefs.light ? "246,248,250" : "13,17,23") + "," + prefs.opacity / 100 + ")",
        }}
      >
        {!bare && (
          <header
            onPointerDown={(e) => begin(e)}
            onDoubleClick={(e) => {
              if (!(e.target as Element).closest("button")) maximize();
            }}
          >
            <TerminalSquare />
            <span className="truncate" title={location.hostname}>
              {/^\d+\./.test(location.hostname) ? location.hostname : location.hostname.split(".")[0]}
            </span>
            <span className={live ? "text-emerald-300" : "text-amber-300"} role="status">
              {status}
            </span>
            <span className="flex-1" />
            {options}
            {control(
              "terminal.pin",
              <Pin className={layout.pinned ? "" : "rotate-45"} />,
              () => set({ ...layout, pinned: !layout.pinned }),
              layout.pinned,
            )}
            {control("terminal.reset", <RotateCcw />, () => set({ pinned: layout.pinned, maximized: false }))}
            {control("terminal.minimize", <Minus />, () => onMinimize?.(true))}
            {control(
              layout.maximized ? "terminal.restore" : "terminal.maximize",
              layout.maximized ? <Minimize2 /> : <Maximize2 />,
              maximize,
            )}
            {control("common.close", <X />, () => onClose?.())}
          </header>
        )}
        {bare && !hosted && <div className="ts-term-options">{options}</div>}
        {settings && (
          <div
            data-term-settings
            className="ts-term-settings"
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                show(false);
                focus();
              }
            }}
          >
            <label>
              {t("terminal.opacity")} {prefs.opacity}%
              <input
                type="range"
                min={40}
                max={100}
                value={prefs.opacity}
                onChange={(e) => update({ opacity: e.target.valueAsNumber })}
              />
            </label>
            <div className="flex justify-between">
              {[60, 75, 85, 100].map((op) => (
                <button key={op} aria-pressed={op === prefs.opacity} onClick={() => update({ opacity: op })}>
                  {op}%
                </button>
              ))}
            </div>
            <label>
              {t("terminal.font")}
              <select value={prefs.font} onChange={(e) => update({ font: Number(e.target.value) })}>
                {[0, 12, 13, 14, 15, 16, 17, 18, 19, 20].map((n) => (
                  <option key={n} value={n}>
                    {n || t("terminal.auto")}
                  </option>
                ))}
              </select>
            </label>
            {(["autoCopy", "light", "shortcuts"] as const).map((k) => (
              <label key={k}>
                {t("terminal." + k)}
                <input type="checkbox" checked={prefs[k]} onChange={() => update({ [k]: !prefs[k] })} />
              </label>
            ))}
            {live && (
              <button
                className="text-red-300"
                onClick={() => {
                  show(false);
                  end();
                }}
              >
                {t("terminal.endSession")}
              </button>
            )}
            <button
              onClick={() => {
                show(false);
                focus();
              }}
            >
              {t("common.close")}
            </button>
          </div>
        )}
        {children}
        {handles}
      </div>
      {minimized && (
        <button className="ts-term-dock" onClick={() => onMinimize?.(false)}>
          <TerminalSquare size={16} />
          {t("terminal.title")} · {status}
        </button>
      )}
    </>
  );
}
