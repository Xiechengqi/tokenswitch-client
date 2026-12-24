import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, RefreshCw, RotateCcw } from "lucide-react";
import { Button } from "@/components/ui/button";

type ResetCardProps = {
  title: string;
  description: string;
  onRefresh: () => void;
  refreshing: boolean;
  refreshDisabled?: boolean;
  children: ReactNode;
};

export function ResetCard({ title, description, onRefresh, refreshing, refreshDisabled, children }: ResetCardProps) {
  const { t } = useTranslation();
  return (
    <section aria-label={title} className="min-w-0 space-y-3 rounded-md border border-border-default bg-muted/20 p-3">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-2">
          <div className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-md bg-emerald-500 text-white">
            <RotateCcw className="h-4 w-4" aria-hidden="true" />
          </div>
          <div className="min-w-0">
            <h3 className="text-sm font-semibold">{title}</h3>
            <p className="mt-1 text-xs text-muted-foreground">{description}</p>
          </div>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className="h-8 w-8 shrink-0"
          onClick={onRefresh}
          disabled={refreshing || refreshDisabled}
          title={t("common.refresh")}
          aria-label={t("common.refresh")}
        >
          <RefreshCw className={`h-4 w-4 ${refreshing ? "animate-spin" : ""}`} />
        </Button>
      </div>
      {children}
    </section>
  );
}

type ResetBalanceProps = {
  label: string;
  count: number | null;
  unit: string;
  action: string;
  onUse: () => void;
  pending: boolean;
  disabled: boolean;
  children: ReactNode;
};

export function ResetBalance({ label, count, unit, action, onUse, pending, disabled, children }: ResetBalanceProps) {
  return (
    <div className="space-y-3 rounded-md border border-border-default bg-background p-3">
      <div className="flex items-center justify-between gap-3">
        <div>
          <div className="text-xs text-muted-foreground">{label}</div>
          <div className="mt-1 flex items-end gap-1">
            <span className="text-3xl font-semibold leading-none">{count ?? "—"}</span>
            {count != null && <span className="text-xs text-muted-foreground">{unit}</span>}
          </div>
        </div>
        <RotateCcw className="h-5 w-5 text-emerald-600" aria-hidden="true" />
      </div>
      {children}
      <Button type="button" className="w-full" onClick={onUse} disabled={disabled || pending}>
        {pending ? <Loader2 className="mr-2 h-4 w-4 animate-spin" /> : <RotateCcw className="mr-2 h-4 w-4" />}
        {action}
      </Button>
    </div>
  );
}
