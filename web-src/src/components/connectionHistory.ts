import { usageApi } from "@/lib/api/usage";
import { abortableDelay } from "@/lib/sse";
import type { UsageApp, UsageRequest } from "@/types/usage";
import { isFailedRequest } from "./usage/format";

// Bound each phase even if a session refresh or a response body stalls.
// Cancelling the history read must never cancel the actual connection test.
export async function readHistory<T>(signal: AbortSignal, read: (signal: AbortSignal) => Promise<T>, timeout: T) {
  if (signal.aborted) return undefined;
  const controller = new AbortController();
  const abort = () => controller.abort();
  const deadline = window.setTimeout(abort, 2000);
  signal.addEventListener("abort", abort);
  try {
    const stopped = new Promise<T>(resolve => {
      controller.signal.addEventListener("abort", () => resolve(timeout), { once: true });
    });
    return await Promise.race([stopped, read(controller.signal)]);
  } catch {
    // Inaccessible history is not evidence that Router blocked a request.
    return undefined;
  } finally {
    clearTimeout(deadline);
    signal.removeEventListener("abort", abort);
  }
}

interface Baseline {
  filter: { shareId: string; app: UsageApp };
  since: number;
}

export function connectionBaseline(shareId: string, app: UsageApp, signal: AbortSignal) {
  return readHistory<Baseline | undefined>(signal, async lookup => {
    // Omit the range so the server supplies both the clock and the upper bound.
    const filter = { shareId, app };
    const { data, meta } = await usageApi.requests(filter, undefined, 1, lookup);
    return { filter, since: Math.max(meta.generatedAtMs, (data[0]?.startedAtMs ?? 0) + 1) };
  }, undefined);
}

export async function findConnectionFailure(baseline: Baseline, status: number | undefined, signal: AbortSignal) {
  if (!status) return null;
  const { filter, since } = baseline;
  return readHistory<UsageRequest | null>(signal, async lookup => {
    for (const delay of [0, 250, 500, 900]) {
      if (delay) await abortableDelay(delay, lookup);
      const { data } = await usageApi.requests({ ...filter, fromMs: since }, undefined, 50, lookup);
      const match = data.find(row => row.shareId === filter.shareId && row.app === filter.app &&
        row.startedAtMs >= since && row.statusCode === status && isFailedRequest(row));
      if (match) return match;
    }
    return null;
  }, null);
}

// Router strips the dashboard-test header. The usage log retains only the
// generic client family, and the test result has no request ID. Keep a short
// in-memory list across dialog reopens, without storing keys or user data.
interface WebTest {
  shareId: string;
  app: UsageApp;
  since?: number;
  start: number;
  duration: number;
  status?: number;
  success?: boolean;
}

const webTests: WebTest[] = [];

export function rememberWebTest(shareId: string, app: UsageApp, since: number | undefined, start: number,
  result?: { durationMs?: number; status?: number; success?: boolean }) {
  webTests.push({
    shareId, app, since, start, status: result?.status, success: result?.success,
    duration: Math.max(Date.now() - start, result?.durationMs ?? 0),
  });
  if (webTests.length > 100) webTests.shift();
}

export function isWebTest(row: UsageRequest, serverOffset: number) {
  if (row.clientFamily && row.clientFamily !== "other") return false;
  return webTests.some(test => {
    const since = test.since ?? test.start + serverOffset;
    return test.shareId === row.shareId && test.app === row.app &&
      row.startedAtMs >= since && row.startedAtMs <= since + test.duration &&
      (test.status ? row.statusCode === test.status : test.success == null || test.success === (row.outcome === "success"));
  });
}
