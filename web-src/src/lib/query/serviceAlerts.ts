import { useQuery } from "@tanstack/react-query";
import { loadServiceAlerts } from "@/lib/server-legacy-api";

export const serviceAlertsKey = ["serviceAlerts"] as const;

export function useServiceAlertsQuery(enabled = true) {
  return useQuery({ queryKey: serviceAlertsKey, queryFn: loadServiceAlerts, enabled });
}
