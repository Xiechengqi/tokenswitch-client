import { useSyncExternalStore } from "react";

function subscribe(notify: () => void) {
  document.addEventListener("visibilitychange", notify);
  return () => document.removeEventListener("visibilitychange", notify);
}

const visible = () => document.visibilityState !== "hidden";

// Disable the observer itself so event invalidations and initial mounts also
// wait. React Query refetches stale data on the disabled -> enabled transition.
export function useForeground() {
  return useSyncExternalStore(subscribe, visible, () => true);
}

export function useForegroundPolling(interval: number | false, enabled = true) {
  const foreground = useForeground();
  return {
    enabled: enabled && foreground,
    refetchInterval: interval,
    refetchIntervalInBackground: false,
    refetchOnWindowFocus: false,
    ...(interval && { staleTime: interval }),
  };
}
