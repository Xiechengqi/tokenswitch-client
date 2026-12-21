import { useId, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, CircleHelp, type LucideIcon } from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";

export function OpsHelp({ description, id }: { description: string; id?: string }) {
  return (
    <TooltipProvider delayDuration={200}>
      <Tooltip>
        <TooltipTrigger asChild>
          <button type="button" aria-label={description}
            className="shrink-0 rounded-full text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring">
            <CircleHelp className="size-3.5" />
          </button>
        </TooltipTrigger>
        <TooltipContent className="max-w-[min(20rem,90vw)] leading-5">{description}</TooltipContent>
      </Tooltip>
      {id && <span className="sr-only" id={id}>{description}</span>}
    </TooltipProvider>
  );
}

export function ActivityCard({ icon: Icon, iconClass, title, summary, automatic, onClose, children }: {
  icon: LucideIcon;
  iconClass: string;
  title: string;
  summary: ReactNode;
  automatic?: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  return (
    <Collapsible className="min-w-0 rounded-lg border border-border bg-card data-[state=open]:border-primary/40"
      onOpenChange={(open) => { if (!open) onClose(); }}>
      <CollapsibleTrigger type="button" className="group flex w-full items-center gap-3 rounded-lg px-3 py-2.5 text-left transition-colors hover:bg-muted/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
        <span className={cn("grid size-8 shrink-0 place-items-center rounded-md", iconClass)}>
          <Icon className="size-[17px]" aria-hidden />
        </span>
        <span className="flex min-w-0 flex-1 flex-col gap-1 sm:flex-row sm:items-center sm:gap-3">
          <span className="flex flex-wrap items-center gap-2">
            <span className="text-sm font-medium">{title}</span>
            {automatic && <span className="rounded bg-primary/10 px-1.5 py-0.5 text-xs text-blue-700 dark:text-blue-300">
              {t("buddyOps.auto")}
            </span>}
          </span>
          <span className="min-w-0 text-xs tabular-nums text-muted-foreground sm:ml-auto sm:text-right">
            {summary}
          </span>
        </span>
        <ChevronDown className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[state=open]:rotate-180" aria-hidden />
      </CollapsibleTrigger>
      <CollapsibleContent>
        <div className="mx-3 space-y-3 border-t border-border py-3 leading-5">{children}</div>
      </CollapsibleContent>
    </Collapsible>
  );
}

export function ActivitySwitch({ label, checked, disabled, onChange }: {
  label: string;
  checked: boolean;
  disabled: boolean;
  onChange: (value: boolean) => void;
}) {
  const id = useId();
  return (
    <div className="flex items-center justify-between gap-3">
      <Label htmlFor={id} className="text-xs font-normal leading-5">{label}</Label>
      <Switch id={id} checked={checked} disabled={disabled} onCheckedChange={onChange} />
    </div>
  );
}
