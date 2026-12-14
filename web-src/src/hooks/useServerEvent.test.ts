import { QueryClient } from "@tanstack/react-query";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { consumeAuthenticatedSse, SseHttpError, type ConsumeSseOptions } from "@/lib/sse";
import { SERVER_AUTH_EXPIRED_EVENT } from "@/lib/routerAuth";
import { ServerEvents } from "./useServerEvent";

const session = vi.hoisted(() => ({ value: "initial" }));
vi.mock("@/lib/runtime", () => ({ readWebSessionToken: () => session.value }));
vi.mock("@/lib/sse", async (actual) => ({
  ...await actual<object>(),
  consumeAuthenticatedSse: vi.fn(),
}));

const stream = vi.mocked(consumeAuthenticatedSse);
function hold(_url: string, { signal }: ConsumeSseOptions) {
  return new Promise<void>((resolve) => signal.addEventListener("abort", () => resolve()));
}

beforeEach(() => {
  session.value = "initial";
  stream.mockReset().mockImplementation(hold);
});
afterEach(() => vi.useRealTimers());

it("coalesces strict remounts and isolates subscribers sharing all four events", async () => {
  const hub = new ServerEvents(new QueryClient());
  hub.subscribe("usage.created", vi.fn())();
  const names = ["usage.created", "usage.updated", "provider-health.changed", "oauth-quota-updated"];
  const listeners = names.map(() => vi.fn());
  const off = names.map((name, i) => hub.subscribe(name, listeners[i]));
  off.push(hub.subscribe(names[0], () => { throw new Error("listener failed"); }));
  await Promise.resolve();
  expect(stream).toHaveBeenCalledTimes(1);
  const { onEvent, signal } = stream.mock.calls[0][1];
  await onEvent({ event: names[0], data: "{" });
  for (const event of names) await onEvent({ event, data: '{"ok":true}' });
  for (const callback of listeners) {
    expect(callback).toHaveBeenCalledExactlyOnceWith({ ok: true });
  }
  off.shift()!();
  expect(signal.aborted).toBe(false);
  for (const unsubscribe of off) unsubscribe();
  expect(signal.aborted).toBe(true);
});

it("drops stale callbacks and cannot restart after authentication expires", async () => {
  const queries = new QueryClient();
  const invalidate = vi.spyOn(queries, "invalidateQueries");
  const hub = new ServerEvents(queries);
  const listener = vi.fn();
  const off = hub.subscribe("usage.created", listener);
  await Promise.resolve();
  session.value = "rotated";
  window.dispatchEvent(new Event("client-window-renewed"));
  window.dispatchEvent(new Event("storage"));
  await Promise.resolve();
  expect(stream).toHaveBeenCalledTimes(2);
  const old = stream.mock.calls[0][1];
  const current = stream.mock.calls[1][1];
  expect(old.signal.aborted).toBe(true);
  old.onOpen?.();
  expect(invalidate).not.toHaveBeenCalled();
  current.onOpen?.();
  expect(invalidate).toHaveBeenCalledTimes(1);
  await old.onEvent({ event: "usage.created", data: "1" });
  await current.onEvent({ event: "usage.created", data: "2" });
  expect(listener).toHaveBeenCalledExactlyOnceWith(2);
  window.dispatchEvent(new Event(SERVER_AUTH_EXPIRED_EVENT));
  window.dispatchEvent(new Event("storage"));
  await Promise.resolve();
  expect(current.signal.aborted).toBe(true);
  expect(stream).toHaveBeenCalledTimes(2);
  off();
});

it("obeys busy Retry-After once, stops on 410 and cancels pending retries", async () => {
  vi.useFakeTimers();
  stream.mockRejectedValueOnce(new SseHttpError("busy", 429, 5000))
    .mockRejectedValueOnce(new SseHttpError("expired", 410, 0));
  const hub = new ServerEvents(new QueryClient());
  const off = hub.subscribe("usage.updated", vi.fn());
  await vi.advanceTimersByTimeAsync(4999);
  expect(stream).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(60000);
  expect(stream).toHaveBeenCalledTimes(2);
  off();
  stream.mockRejectedValueOnce(new Error("offline"));
  const detach = hub.subscribe("usage.updated", vi.fn());
  await vi.advanceTimersByTimeAsync(1);
  detach();
  await vi.advanceTimersByTimeAsync(60000);
  expect(stream).toHaveBeenCalledTimes(3);
});
