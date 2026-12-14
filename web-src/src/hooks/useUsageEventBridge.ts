import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { usageKeys } from "@/lib/query/usage";
import { useServerEvent } from "./useServerEvent";

export function useUsageEventBridge() {
  const queryClient = useQueryClient();
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const invalidate = () => {
    if (timer.current !== undefined) return;
    timer.current = window.setTimeout(() => {
      timer.current = undefined;
      void queryClient.invalidateQueries({ queryKey: usageKeys.all });
    }, 150);
  };
  useServerEvent("usage.created", invalidate);
  useServerEvent("usage.updated", invalidate);
}
