import type { MouseEvent, ReactNode } from "react";
import { Clock, RefreshCw } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "@/lib/utils";

export function ProviderInUseTag() {
  const { t } = useTranslation();

  return (
    <span className="inline-flex items-center rounded-md bg-blue-100 px-1.5 py-0.5 text-[10px] font-semibold text-blue-600 dark:bg-blue-900/50 dark:text-blue-400">
      {t("provider.inUse", { defaultValue: "使用中" })}
    </span>
  );
}

interface ProviderQuotaMetaRowProps {
  timeLabel: string;
  failed?: boolean;
  loading?: boolean;
  onRefresh: (event: MouseEvent<HTMLButtonElement>) => void;
  refreshTitle: string;
  leading?: ReactNode;
  className?: string;
}

export function ProviderQuotaMetaRow({
  timeLabel,
  failed,
  loading = false,
  onRefresh,
  refreshTitle,
  leading,
  className,
}: ProviderQuotaMetaRowProps) {
  return (
    <div className={cn("flex min-w-0 max-w-full items-center gap-2 justify-end", className)}>
      {leading}
      <span className={cn(
        "flex min-w-0 items-center gap-1 text-right text-[10px] whitespace-normal [overflow-wrap:anywhere]",
        failed ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground/70",
      )}>
        <Clock size={10} className="shrink-0" />
        {timeLabel}
      </span>
      <button
        type="button"
        onClick={onRefresh}
        disabled={loading}
        className="flex-shrink-0 rounded p-1 text-muted-foreground transition-colors hover:bg-muted disabled:opacity-50"
        title={refreshTitle}
      >
        <RefreshCw size={12} className={loading ? "animate-spin" : ""} />
      </button>
    </div>
  );
}
