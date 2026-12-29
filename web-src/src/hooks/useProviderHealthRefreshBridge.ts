import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { providerHealthKeys } from "@/lib/query/providerHealth";
import { usageKeys } from "@/lib/query/usage";
import { useServerEvent } from "./useServerEvent";

interface ProviderHealthChangedPayload {
  app?: string;
}

export function useProviderHealthRefreshBridge(): void {
  const queryClient = useQueryClient();
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  // Batch all apps together. A report already in flight may predate the last probe.
  function scheduleHomeRefresh() {
    if (timer.current !== undefined) return;
    timer.current = window.setTimeout(() => {
      timer.current = undefined;
      if (queryClient.isFetching({ queryKey: usageKeys.home })) {
        scheduleHomeRefresh();
        return;
      }
      void queryClient.invalidateQueries({
        queryKey: usageKeys.home,
        refetchType: document.hidden ? "none" : "active",
      });
    }, 2_000);
  }

  useServerEvent<ProviderHealthChangedPayload>(
    "provider-health.changed",
    (payload) => {
      scheduleHomeRefresh();
      const app = payload?.app;
      void queryClient.invalidateQueries({
        queryKey: app ? providerHealthKeys.app(app) : providerHealthKeys.all,
      });
    },
  );
}
