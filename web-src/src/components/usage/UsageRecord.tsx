import { useTranslation } from "react-i18next";
import type { UsageFilters, UsageMetrics } from "@/types/usage";

export function UsageRecord({ metrics, onRecords, scope, detail }: {
  metrics?: Pick<UsageMetrics, "successCount" | "missingUsageOnSuccessCount">;
  detail?: boolean;
  onRecords?: (filters: UsageFilters) => void;
  scope?: Pick<UsageFilters, "shareId" | "userEmail">;
}) {
  const { t } = useTranslation();
  if (!metrics?.successCount) return <>-</>;
  if (!metrics.missingUsageOnSuccessCount) return <>{t("usage.complete")}</>;
  const label = t(detail ? "usage.missingUsageDetail" : "usage.missingUsage", { count: metrics.missingUsageOnSuccessCount });
  if (!onRecords) return <>{label}</>;
  return (
    <button type="button" className="text-primary underline underline-offset-4"
      onClick={() => onRecords({ ...scope, outcome: "success", usageState: "missing_on_success" })}>
      {label}
    </button>
  );
}
