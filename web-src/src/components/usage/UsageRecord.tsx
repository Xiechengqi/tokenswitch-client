import { useTranslation } from "react-i18next";
import type { UsageFilters, UsageMetrics } from "@/types/usage";

export function UsageRecord({ metrics, onRecords, scope }: {
  metrics?: UsageMetrics;
  onRecords: (filters: UsageFilters) => void;
  scope?: Pick<UsageFilters, "shareId" | "userEmail">;
}) {
  const { t } = useTranslation();
  if (!metrics?.successCount) return <>-</>;
  if (!metrics.missingUsageOnSuccessCount) return <>{t("usage.complete")}</>;
  return (
    <button type="button" className="text-primary underline underline-offset-4"
      onClick={() => onRecords({ ...scope, outcome: "success", usageState: "missing_on_success" })}>
      {t("usage.missingUsage", { count: metrics.missingUsageOnSuccessCount })}
    </button>
  );
}
