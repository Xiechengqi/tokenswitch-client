import { createContext, useContext, useEffect, useRef } from "react";
import type { QueryClient } from "@tanstack/react-query";

import { readWebSessionToken } from "@/lib/runtime";
import { SERVER_AUTH_EXPIRED_EVENT } from "@/lib/routerAuth";
import { abortableDelay, consumeAuthenticatedSse, isAbortError, SseHttpError } from "@/lib/sse";

type Handler = (payload: unknown) => void | Promise<void>;

// One instance per mounted, authenticated workspace. The event endpoint already
// broadcasts all names. Terminal and upgrade output have separate endpoints.
export class ServerEvents {
  private readonly listeners = new Map<string, Set<Handler>>();
  private connection?: AbortController;
  private session: string | null = null;
  private expired = false;

  constructor(private readonly queries: QueryClient) {}

  subscribe(name: string, handler: Handler) {
    if (!this.listeners.size) {
      window.addEventListener("router-auth-changed", this.refresh);
      window.addEventListener("client-window-renewed", this.refresh);
      window.addEventListener("storage", this.refresh);
      window.addEventListener(SERVER_AUTH_EXPIRED_EVENT, this.expire);
    }
    const handlers = this.listeners.get(name) ?? new Set<Handler>();
    handlers.add(handler);
    this.listeners.set(name, handlers);
    this.refresh();
    return () => {
      handlers.delete(handler);
      if (!handlers.size) this.listeners.delete(name);
      if (!this.listeners.size) {
        this.stop();
        window.removeEventListener("router-auth-changed", this.refresh);
        window.removeEventListener("client-window-renewed", this.refresh);
        window.removeEventListener("storage", this.refresh);
        window.removeEventListener(SERVER_AUTH_EXPIRED_EVENT, this.expire);
      }
    };
  }

  private expire = () => {
    this.expired = true;
    this.stop();
  };

  private stop = () => {
    this.connection?.abort();
    this.connection = undefined;
    this.session = null;
  };

  private refresh = () => {
    const session = readWebSessionToken();
    if (this.expired || this.session === session) return;
    const replacing = !!this.connection;
    this.stop();
    if (!session || !this.listeners.size) return;
    this.session = session;
    const controller = this.connection = new AbortController();
    // Coalesce StrictMode's immediate setup/cleanup/setup.
    queueMicrotask(() => void this.run(controller.signal, replacing));
  };

  private async run(signal: AbortSignal, resync: boolean) {
    let attempt = 0;
    while (!signal.aborted) {
      let retryAfter = 0;
      const start = Date.now();
      try {
        await consumeAuthenticatedSse("/web-api/events", {
          signal,
          onOpen: () => {
            if (!resync || signal.aborted) return;
            // No replay cursor. Refresh only active consumers of lost events.
            void this.queries.invalidateQueries({
              predicate: ({ queryKey: key }) =>
                key[0] === "usage" || key[0] === "providerHealth" || key[1] === "quota",
            }, { cancelRefetch: false });
          },
          onEvent: async ({ event, data }) => {
            const handlers = this.listeners.get(event);
            if (!handlers || signal.aborted) return;
            let payload: unknown;
            try { payload = JSON.parse(data); } catch { return; }
            await Promise.allSettled([...handlers].map(async (handler) => {
              if (!signal.aborted && handlers.has(handler)) await handler(payload);
            }));
          },
        });
      } catch (error) {
        if (signal.aborted || isAbortError(error)) return;
        if (error instanceof SseHttpError) {
          if ([401, 403, 410].includes(error.status)) return;
          retryAfter = error.retryAfterMs;
        }
      }
      if (signal.aborted) return;
      resync = true;
      if (Date.now() - start >= 15_000) attempt = 0;
      const backoff = Math.min(30_000, 500 * 2 ** Math.min(attempt++, 6) * (1 + Math.random()));
      await abortableDelay(Math.max(retryAfter, backoff), signal).catch(() => undefined);
    }
  }
}

export const ServerEventScope = createContext<ServerEvents | null>(null);

export function useServerEvent<P = unknown>(
  eventName: string,
  handler: (payload: P) => void | Promise<void>,
): void {
  const events = useContext(ServerEventScope);
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  useEffect(() => events?.subscribe(eventName, (payload) => handlerRef.current(payload as P)),
    [events, eventName]);
}
