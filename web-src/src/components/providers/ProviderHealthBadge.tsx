import { failedProbe } from "@/server/providers/bundles/serviceTrouble";
import { healthDetails, healthReason } from "./healthExplanation";
import { cn } from "@/lib/utils";
import { useTranslation } from "react-i18next";
import type { ProviderHealth } from "@/types/proxy";

interface ProviderHealthBadgeProps {
  health: ProviderHealth;
  className?: string;
}

export function ProviderHealthBadge({
  health,
  className,
}: ProviderHealthBadgeProps) {
  const { t } = useTranslation();

  const getStatus = () => {
    if (health.probe_support === "unsupported") {
      return {
        labelKey: "health.unsupported",
        color: "bg-muted-foreground/60",
        bgColor: "bg-muted",
        textColor: "text-muted-foreground",
      };
    }
    if (health.status === "healthy") {
      return {
        labelKey: "health.operational",
        color: "bg-emerald-500",
        bgColor: "bg-emerald-500/10",
        textColor: "text-emerald-700 dark:text-emerald-400",
      };
    }
    if (health.status === "degraded") {
      return {
        labelKey: "health.degraded",
        color: "bg-amber-500",
        bgColor: "bg-amber-500/10",
        textColor: "text-amber-700 dark:text-amber-400",
      };
    }
    if (health.confirmation_pending) {
      return {
        labelKey: "health.confirmationPending",
        color: "bg-amber-500",
        bgColor: "bg-amber-500/10",
        textColor: "text-amber-700 dark:text-amber-400",
      };
    }
    if (failedProbe(health)) {
      return {
        labelKey: "health.unavailable",
        color: "bg-red-500",
        bgColor: "bg-red-500/10",
        textColor: "text-red-700 dark:text-red-400",
      };
    }
    return {
      labelKey: "health.unknown",
      color: "bg-muted-foreground/60",
      bgColor: "bg-muted",
      textColor: "text-muted-foreground",
    };
  };

  const statusConfig = getStatus();
  const label = t(statusConfig.labelKey);
  const details = [label, healthReason(health, t), ...healthDetails(health, t)].filter(Boolean);

  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 px-2 py-1 rounded-full text-xs font-medium",
        statusConfig.bgColor,
        statusConfig.textColor,
        className,
      )}
      title={details.join("\n")}
    >
      <span className={cn("w-2 h-2 rounded-full", statusConfig.color)} />
      <span>{label}</span>
    </span>
  );
}
