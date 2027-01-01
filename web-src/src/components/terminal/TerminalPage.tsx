import { ConfirmDialog } from "@/components/ConfirmDialog";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { TerminalWindow, useTerminalPrefs, type WindowProps } from "./terminalWindow";
import { terminalSelection } from "./terminalSelection";
import { Terminal, type ITheme } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import "@fontsource/source-code-pro/latin-400.css";

import { errorDetail, safeErrorDetail } from "@/utils/errorUtils";
import { jsonFetch } from "@/lib/runtime";
import { consumeAuthenticatedSse, isAbortError, type ServerSentEvent } from "@/lib/sse";

type ConnState = "connecting" | "replaying" | "live" | "closed" | "error";

type TerminalMessage = {
  t?: string;
  d?: string;
  m?: string;
};

const MIN_FONT = 12;
const MAX_FONT = 18;
const TARGET_COLS = 100;
const INPUT_BATCH_MS = 12;
const RESIZE_INTERVAL = 60;

// Keep ANSI text legible at the default 85% window opacity, even over the opposite theme.
const LIGHT_TERMINAL_THEME: ITheme = {
  background: "#00000000",
  foreground: "#1f2328",
  cursor: "#1f2328",
  selectionBackground: "#0969da55",
  black: "#24292f",
  red: "#ac1c26",
  green: "#116329",
  yellow: "#4d2d00",
  blue: "#094c99",
  magenta: "#5726ad",
  cyan: "#145054",
  white: "#414951",
  brightBlack: "#414c59",
  brightRed: "#a40e26",
  brightGreen: "#15662c",
  brightYellow: "#633c01",
  brightBlue: "#0056b5",
  brightMagenta: "#692ed9",
  brightCyan: "#205f6f",
  brightWhite: "#525960",
};

const DARK_TERMINAL_THEME: ITheme = {
  background: "#00000000",
  foreground: "#e6edf3",
  cursor: "#e6edf3",
  selectionBackground: "#58a6ff55",
  black: "#98a0ab",
  red: "#ff7b72",
  green: "#3fb950",
  yellow: "#d29922",
  blue: "#58a6ff",
  magenta: "#bc8cff",
  cyan: "#39c5cf",
  white: "#b1bac4",
  brightBlack: "#a1aab5",
  brightRed: "#ffa198",
  brightGreen: "#56d364",
  brightYellow: "#e3b341",
  brightBlue: "#79c0ff",
  brightMagenta: "#d2a8ff",
  brightCyan: "#56d4dd",
  brightWhite: "#f0f6fc",
};

function encodeBytes(data: string | Uint8Array): string {
  const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
  let binary = "";
  bytes.forEach((byte) => {
    binary += String.fromCharCode(byte);
  });
  return btoa(binary);
}

function decodeBase64(data: string): Uint8Array {
  const binary = atob(data);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

function computeFontSize(width: number): number {
  if (width <= 0) return 14;
  const estimated = Math.floor(width / (TARGET_COLS * 0.6));
  return Math.min(MAX_FONT, Math.max(MIN_FONT, estimated || 14));
}

function parseTerminalMessage(event: ServerSentEvent): TerminalMessage | null {
  if (event.event !== "terminal") return null;
  try {
    return JSON.parse(event.data) as TerminalMessage;
  } catch {
    return null;
  }
}

function readableError(error: unknown, fallback: string): string {
  if (typeof error === "string" && error.trim()) return error.trim();
  if (!(error instanceof Error) || !error.message.trim()) return fallback;
  const message = errorDetail(error).trim();
  if (message.startsWith("{")) {
    try {
      const payload = JSON.parse(message);
      const reason = payload.error || payload.message;
      return typeof reason === "string" ? safeErrorDetail(reason) || fallback : fallback;
    } catch {
      return error.message;
    }
  }
  return error.message;
}

export default function TerminalPage(props: WindowProps) {
  const { t } = useTranslation();
  const translate = useRef(t);
  translate.current = t;
  const preferences = useTerminalPrefs();
  const prefs = useRef(preferences.prefs);
  prefs.current = preferences.prefs;
  const [attempt, retry] = useState(0);
  const [notice, setNotice] = useState("");
  const [ctrl, setCtrl] = useState(false);
  const ctrlRef = useRef(false);
  const noticeTimer = useRef<number>();
  const visible = useRef(!props.minimized);
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const streamAbortRef = useRef<AbortController | null>(null);
  const streamReadyRef = useRef(false);
  const requestResizeRef = useRef<(() => void) | null>(null);
  const disposedRef = useRef(false);
  const [connState, setConnState] = useState<ConnState>("connecting");
  const [error, setError] = useState<string | null>(null);
  const [confirmEnd, setConfirmEnd] = useState(false);
  const [ending, setEnding] = useState(false);

  const fitAndResize = useCallback(() => {
    const term = termRef.current;
    const fit = fitRef.current;
    const host = hostRef.current;
    if (!visible.current || !term || !fit || !host || host.clientWidth < 32 || host.clientHeight < 32) return;
    const nextFont = prefs.current.font || computeFontSize(host.clientWidth);
    if (term.options.fontSize !== nextFont) {
      term.options.fontSize = nextFont;
    }
    try {
      fit.fit();
    } catch {
      return;
    }
    requestResizeRef.current?.();
  }, []);

  const onVisible = useCallback(
    (shown: boolean) => {
      visible.current = shown;
      if (!shown) {
        ctrlRef.current = false;
        setCtrl(false);
        termRef.current?.blur();
        return;
      }
      requestAnimationFrame(fitAndResize);
    },
    [fitAndResize],
  );
  useEffect(() => {
    onVisible(!props.minimized);
    if (!props.bare && !props.minimized) termRef.current?.focus();
  }, [props.bare, props.minimized, onVisible]);
  useEffect(() => {
    if (termRef.current)
      termRef.current.options.theme = preferences.prefs.light ? LIGHT_TERMINAL_THEME : DARK_TERMINAL_THEME;
  }, [preferences.prefs.light]);
  useEffect(fitAndResize, [fitAndResize, preferences.prefs.font]);
  useEffect(() => {
    const t = (key: string) => translate.current(key);
    disposedRef.current = false;
    streamReadyRef.current = false;
    setError(null);
    const host = hostRef.current;
    if (!host) return;

    const term = new Terminal({
      convertEol: true,
      cursorBlink: true,
      scrollback: 1000,
      fontFamily: '"Source Code Pro", ui-monospace, SFMono-Regular, Menlo, monospace',
      fontSize: prefs.current.font || computeFontSize(host.clientWidth),
      allowTransparency: true,
      theme: prefs.current.light ? LIGHT_TERMINAL_THEME : DARK_TERMINAL_THEME,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(host);
    termRef.current = term;
    fitRef.current = fit;
    if (visible.current && !document.querySelector('[role="alertdialog"],[aria-modal="true"]')) term.focus();
    const releaseSelection = terminalSelection(
      term,
      host,
      () => prefs.current.autoCopy,
      (ok) => {
        setNotice(t(ok ? "terminal.copied" : "terminal.manual"));
        clearTimeout(noticeTimer.current);
        noticeTimer.current = window.setTimeout(() => setNotice(""), ok ? 900 : 4000);
      },
    );

    const controller = new AbortController();
    streamAbortRef.current = controller;
    let inputBuffer = "";
    let inputTimer: number | null = null;
    let inputSending = false;
    let fitTimer: number | undefined;
    let lastSize = "";
    let resizing = false;

    const failConnection = (cause: unknown) => {
      if (disposedRef.current || controller.signal.aborted) return;
      streamReadyRef.current = false;
      setConnState("error");
      setError(readableError(cause, t("terminal.connectionFailed")));
      controller.abort();
    };

    const flushInput = async () => {
      if (inputSending || !streamReadyRef.current || !inputBuffer) return;
      inputSending = true;
      try {
        while (inputBuffer && streamReadyRef.current && !controller.signal.aborted) {
          const data = inputBuffer;
          inputBuffer = "";
          await jsonFetch("/web-api/terminal/input", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify({ d: encodeBytes(data) }),
            signal: controller.signal,
          });
        }
      } catch (cause) {
        if (!isAbortError(cause)) failConnection(cause);
      } finally {
        inputSending = false;
      }
    };

    const scheduleInput = (data: string) => {
      if (!visible.current || !streamReadyRef.current || controller.signal.aborted) return;
      inputBuffer += data;
      if (inputSending || inputTimer !== null) return;
      inputTimer = window.setTimeout(() => {
        inputTimer = null;
        void flushInput();
      }, INPUT_BATCH_MS);
    };

    requestResizeRef.current = async () => {
      if (resizing || !visible.current || !streamReadyRef.current || controller.signal.aborted) return;
      resizing = true;
      try {
        while (visible.current && streamReadyRef.current && !controller.signal.aborted) {
          const body = JSON.stringify({ c: term.cols, r: term.rows });
          if (lastSize === body) break;
          await jsonFetch("/web-api/terminal/resize", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body,
            signal: controller.signal,
          });
          lastSize = body;
        }
      } catch (cause) {
        if (!isAbortError(cause)) failConnection(cause);
      } finally {
        resizing = false;
      }
    };

    const handleEvent = (event: ServerSentEvent) => {
      if (disposedRef.current || controller.signal.aborted) return;
      const message = parseTerminalMessage(event);
      if (!message) return;
      switch (message.t) {
        case "rb":
          setConnState("replaying");
          break;
        case "re":
          streamReadyRef.current = true;
          setConnState("live");
          fitAndResize();
          break;
        case "out":
          if (message.d) term.write(decodeBase64(message.d));
          break;
        case "exit":
          streamReadyRef.current = false;
          setConnState("closed");
          setError(t("terminal.detached"));
          break;
        case "err":
          failConnection(message.m || t("terminal.unknownError"));
          break;
        default:
          break;
      }
    };

    setConnState("connecting");
    void consumeAuthenticatedSse("/web-api/terminal/stream", {
      signal: controller.signal,
      onEvent: handleEvent,
    })
      .then(() => {
        if (disposedRef.current || controller.signal.aborted) return;
        streamReadyRef.current = false;
        setConnState("closed");
      })
      .catch((cause) => {
        if (!isAbortError(cause)) failConnection(cause);
      });

    const dataSub = term.onData((data) => {
      if (ctrlRef.current) {
        ctrlRef.current = false;
        setCtrl(false);
        if (/^[a-z@\[\]\\^_]$/i.test(data)) data = String.fromCharCode(data.toUpperCase().charCodeAt(0) & 31);
      }
      scheduleInput(data);
    });
    const ro = new ResizeObserver(() => {
      if (fitTimer === undefined)
        fitTimer = window.setTimeout(() => {
          fitTimer = undefined;
          fitAndResize();
        }, RESIZE_INTERVAL);
    });
    window.addEventListener("pointerup", fitAndResize);
    ro.observe(host);
    window.addEventListener("resize", fitAndResize);

    return () => {
      disposedRef.current = true;
      streamReadyRef.current = false;
      controller.abort();
      window.removeEventListener("resize", fitAndResize);
      ro.disconnect();
      window.removeEventListener("pointerup", fitAndResize);
      releaseSelection();
      clearTimeout(noticeTimer.current);
      dataSub.dispose();
      if (inputTimer !== null) window.clearTimeout(inputTimer);
      clearTimeout(fitTimer);
      requestResizeRef.current = null;
      streamAbortRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [attempt, fitAndResize]);

  const endSession = useCallback(async () => {
    if (ending || !streamReadyRef.current) return;
    setConfirmEnd(false);
    const session = streamAbortRef.current;
    setEnding(true);
    try {
      await jsonFetch("/web-api/terminal/session/end", { method: "POST" });
      if (session !== streamAbortRef.current) return;
      streamReadyRef.current = false;
      session?.abort();
      setError(null);
      setConnState("closed");
      termRef.current?.writeln("");
      termRef.current?.writeln(t("terminal.sessionEnded"));
    } catch (cause) {
      setError(readableError(cause, t("terminal.unknownError")));
    } finally {
      setEnding(false);
    }
  }, [t, ending]);

  const statusLabel = (() => {
    switch (connState) {
      case "connecting":
        return t("terminal.statusConnecting");
      case "replaying":
        return t("terminal.statusReplaying");
      case "live":
        return t("terminal.statusLive");
      case "closed":
        return t("terminal.statusClosed");
      case "error":
        return t("terminal.statusError");
      default:
        return "";
    }
  })();

  return (
    <TerminalWindow
      {...props}
      {...preferences}
      status={statusLabel}
      live={connState === "live"}
      end={() => setConfirmEnd(true)}
      focus={() => termRef.current?.focus()}
      onVisible={onVisible}
    >
      <ConfirmDialog
        title={t("terminal.endSession")}
        message={t("terminal.confirmEnd")}
        isOpen={confirmEnd && connState==="live"}
        onCancel={()=>setConfirmEnd(false)}
        confirmDisabled={ending}
        onConfirm={endSession}
        confirmText={t("terminal.endSession")}
      />
      {notice && <span className="ts-term-notice" role="status">{notice}</span>}
      {(error || connState === "closed") && (
        <div className="ts-term-note" role="status" style={props.bare ? undefined : { top: 50 }}>
          {error || statusLabel}
          {(connState === "closed" || connState === "error") && (
            <button
              disabled={ending}
              onClick={() => {
                setConfirmEnd(false);
                setNotice("");
                setCtrl(false);
                ctrlRef.current = false;
                retry((n) => n + 1);
              }}
            >
              {t("terminal.retry")}
            </button>
          )}
        </div>
      )}
      <div ref={hostRef} className="min-h-0 flex-1 overflow-hidden p-2" />
      {preferences.prefs.shortcuts && (
        <div className="ts-term-keys" onPointerDown={(e) => e.preventDefault()}>
          <button
            aria-pressed={ctrl}
            onClick={() => {
              ctrlRef.current = !ctrl;
              setCtrl(!ctrl);
              termRef.current?.focus();
            }}
          >
            Ctrl
          </button>
          {Object.entries({
            Esc: "\x1b",
            Tab: "\t",
            "^C": "\x03",
            "←": "\x1b[D",
            "↑": "\x1b[A",
            "↓": "\x1b[B",
            "→": "\x1b[C",
            Home: "\x1b[H",
            End: "\x1b[F",
          }).map(([label, data]) => (
            <button
              key={label}
              onClick={() => {
                termRef.current?.input(data, true);
                termRef.current?.focus();
              }}
            >
              {label}
            </button>
          ))}
        </div>
      )}
    </TerminalWindow>
  );
}
