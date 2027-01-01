import { useEffect, useRef, useState } from "react";
import { usageApi } from "@/lib/api/usage";
import type { UsageApp, UsageRequest } from "@/types/usage";
import { isWebTest, readHistory } from "./connectionHistory";

const MINUTE = 60_000;
const WEEK = 7 * 24 * 60 * MINUTE;

interface Scope {
  shareId: string;
  app: UsageApp;
  userEmail?: string;
}

function matches(row: UsageRequest, scope: Scope, offset: number) {
  return row.shareId === scope.shareId && row.app === scope.app && row.recordKind === "user_inference" &&
    row.outcome !== "pending" && (!scope.userEmail || row.userEmail?.trim().toLowerCase() === scope.userEmail) &&
    !isWebTest(row, offset);
}

async function openWatch(scope: Scope, opened: number, signal: AbortSignal) {
  // The default range is one day. Ask for older successes only when needed.
  // Subtract elapsed time (e.g. loading the instructions), never compare
  // absolute browser timestamps against the server's request timestamps.
  const start = Date.now();
  const query = { ...scope, outcome: "success" as const };
  const { data, meta } = await usageApi.requests(query, undefined, scope.userEmail ? 20 : 1, signal);
  const since = Math.max(0, meta.generatedAtMs - (start - opened));
  if (!scope.userEmail || signal.aborted) return { since };

  const fromMs = Math.max(0, since - WEEK);
  const prior = (row: UsageRequest) => matches(row, scope, since - opened) && row.outcome === "success" &&
    row.startedAtMs >= fromMs && row.startedAtMs < since;
  const previous = data.find(prior);
  if (previous || meta.fromMs <= fromMs) return { since, previous };
  // A slow or failed lookback must not prevent live checks.
  const older = async (lookup: AbortSignal) => {
    const page = await usageApi.requests({ ...query, fromMs, toMs: meta.fromMs }, undefined, 20, lookup);
    return page.data.find(prior);
  };
  return { since, older };
}

async function latestRequest(scope: Scope, opened: number, since: number, signal: AbortSignal) {
  const { data, meta } = await usageApi.requests({ ...scope, fromMs: since }, undefined, 50, signal);
  const rows = data.filter(row => row.startedAtMs >= since && matches(row, scope, since - opened));
  return { now: meta.generatedAtMs, request: rows.find(row => row.outcome === "success") ?? rows[0] };
}

// The panel is keyed by share, app and session. Tabs and visibility pause
// the same watch so they cannot turn an old success into a new one.
export function useToolConnection(shareId: string, app: UsageApp, email: string | undefined, opened: number, active: boolean) {
  const [started, restart] = useState(opened);
  const since = useRef<number>();
  const [previous, setPrevious] = useState<UsageRequest>();
  const [latest, setLatest] = useState<Awaited<ReturnType<typeof latestRequest>>>();
  const [inspecting, setInspecting] = useState(false);
  const [status, setStatus] = useState<"checking" | "waiting" | "unavailable" | "denied">("checking");
  const [tips, setTips] = useState(false);
  const [paused, setPaused] = useState(false);
  const failures = useRef(0);
  const denied = status === "denied";
  const done = latest?.request?.outcome === "success";

  useEffect(() => {
    if (!active || denied || inspecting || paused || done) return;
    const scope = { shareId, app, userEmail: email };
    let timer: number;
    let current: AbortController | undefined;
    let focusTimer: number;
    let blurred = false;
    let lastPoll = 0;

    async function poll(controller: AbortController, returning = false) {
      const start = Date.now();
      lastPoll = start;
      const elapsed = start - started;
      if (elapsed >= 15 * MINUTE) {
        setPaused(true);
        return;
      }
      if (start - opened >= 2 * MINUTE) setTips(true);
      const result = await readHistory(controller.signal, async signal => {
        try {
          return since.current === undefined ? await openWatch(scope, opened, signal)
            : await latestRequest(scope, opened, since.current, signal);
        } catch (error) {
          const status = (error as { status?: number })?.status;
          if (status === 401 || status === 403) return "denied" as const;
        }
      }, undefined);
      if (controller.signal.aborted) return;
      if (result === "denied") {
        setStatus("denied");
        return;
      }
      failures.current = result ? 0 : failures.current + 1;
      if (result) setStatus("waiting");
      else if (failures.current >= 3) setStatus("unavailable");
      if (result && "since" in result) {
        since.current = result.since;
        setPrevious(result.previous);
        if (result.older) {
          void readHistory(controller.signal, result.older, undefined).then(last => {
            if (last && !controller.signal.aborted) setPrevious(last);
          });
        }
        // A hidden tab may have missed or cancelled the baseline read.
        // Its success-only lookback cannot establish the latest outcome.
        if (returning) {
          void poll(controller);
          return;
        }
      } else if (result?.request) {
        setLatest(result);
        if (result.request.outcome === "success") return;
      }
      const interval = elapsed >= 5 * MINUTE ? 15000 : 3000;
      const next = Math.min(start + interval, started + 15 * MINUTE);
      timer = window.setTimeout(() => void poll(controller), Math.max(0, next - Date.now()));
    }

    function stop() {
      clearTimeout(focusTimer);
      clearTimeout(timer);
      current?.abort();
    }
    // Switching to a terminal can leave the tab visible. Don't wait for
    // the slower 15 s timer or repeat a check already started on visibility.
    function blur() { blurred = true; }
    function focus() {
      if (!blurred || document.visibilityState !== "visible") return;
      blurred = false;
      if (Date.now() - lastPoll >= 1000) resumeWatch();
      else {
        clearTimeout(focusTimer);
        focusTimer = window.setTimeout(resumeWatch, 1000);
      }
    }
    function resumeWatch(returning = true) {
      blurred = false;
      stop();
      if (document.visibilityState !== "visible") return;
      current = new AbortController();
      void poll(current, returning);
    }
    const visibility = () => resumeWatch();
    window.addEventListener("blur", blur);
    window.addEventListener("focus", focus);
    document.addEventListener("visibilitychange", visibility);
    resumeWatch(false);
    return () => {
      window.removeEventListener("blur", blur);
      window.removeEventListener("focus", focus);
      document.removeEventListener("visibilitychange", visibility);
      stop();
    };
  }, [active, app, denied, done, email, inspecting, opened, paused, shareId, started]);

  function resume() {
    restart(Date.now());
    setPaused(false);
  }
  return {
    hidden: denied || (status === "checking" && !paused), unavailable: status === "unavailable",
    tips, paused, resume, setInspecting, previous, since: since.current, request: latest?.request, now: latest?.now ?? 0,
  };
}
