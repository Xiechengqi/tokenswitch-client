import { useLayoutEffect, useRef, useState } from "react";
import { type QueryFilters, useQueryClient } from "@tanstack/react-query";

import { usageKeys } from "@/lib/query/usage";
import type { UsageResponse } from "@/types/usage";
import { useServerEvent } from "./useServerEvent";

export function useUsageEventBridge(interval: number) {
  const client = useQueryClient();
  // Hidden queries are disabled but still have observers until the page
  // unmounts. Count their outstanding responses when measuring a round.
  const dashboard: QueryFilters = {
    queryKey: usageKeys.dashboard,
    predicate: query => query.getObserversCount() > 0,
  };
  const [delay, setDelay] = useState(0);
  const [failed, setFailed] = useState(false);
  const round = useRef({
    started: undefined as number | undefined,
    finished: undefined as number | undefined,
    scanMs: 0,
    delay: 0,
    dirty: false,
  });
  const notify = useRef(() => {});
  const refresh = () => {
    if (document.visibilityState === "hidden" || client.isFetching(dashboard)) return;
    round.current.dirty = false;
    void client.refetchQueries(dashboard, { cancelRefetch: false });
  };

  useLayoutEffect(() => {
    const timing = round.current;
    const cache = client.getQueryCache();
    let timer: number | undefined;
    if (!interval) timing.dirty = false;

    function schedule() {
      window.clearTimeout(timer);
      if (!interval || timing.started !== undefined || document.visibilityState === "hidden") return;
      const wait = Math.max(timing.dirty ? 5000 : interval, timing.delay);
      const due = (timing.finished ?? Date.now()) + wait;
      timer = window.setTimeout(refresh, Math.max(0, due - Date.now()));
    }

    // Listen before the observers mount. This measures the initial load,
    // selection changes and retries as well as scheduled refreshes.
    function observe() {
      if (client.isFetching(dashboard)) {
        timing.started ??= Date.now();
        window.clearTimeout(timer);
      } else if (timing.started !== undefined) {
        timing.finished = Date.now();
        timing.delay = Math.max(timing.finished - timing.started, timing.scanMs * 20);
        timing.scanMs = 0;
        timing.started = undefined;
        setDelay(timing.delay);
        setFailed(cache.findAll(dashboard).some(query => query.state.status === "error"));
        schedule();
      }
    }
    const unsubscribe = cache.subscribe(event => {
      if (event.query.queryKey[0] !== usageKeys.dashboard[0]) return;
      // Only count responses from this round, never data retained after an error.
      if (event.type === "updated" && event.action.type === "success" &&
          timing.started !== undefined && event.query.getObserversCount() > 0) {
        const response = event.action.data as UsageResponse<unknown> | undefined;
        timing.scanMs = Math.max(timing.scanMs, response?.scanMs ?? 0);
      }
      if (event.type === "updated" || event.type === "observerRemoved") observe();
    });
    function visibilityChanged() {
      if (timing.finished === undefined && timing.started === undefined) refresh();
      else schedule();
    }
    notify.current = () => {
      if (!interval || timing.dirty) return;
      timing.dirty = true;
      schedule();
    };
    observe();
    schedule();
    document.addEventListener("visibilitychange", visibilityChanged);
    return () => {
      unsubscribe();
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibilityChanged);
    };
  }, [client, interval]);

  useServerEvent("usage.created", () => notify.current());
  useServerEvent("usage.updated", () => notify.current());
  return { delay, failed, refresh };
}
