import { useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { DetailPopover } from "./DetailPopover";
import { ChevronDown, LoaderCircle, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { Popover, PopoverAnchor, PopoverContent, PopoverTrigger } from "@/components/ui/popover";

export interface ModelInputProps {
  value: string;
  onValueChange: (value: string) => void;
  id?: string;
  "aria-label"?: string;
  "aria-invalid"?: boolean;
  placeholder?: string;
  className?: string;
  disabled?: boolean;
}

export interface ModelOption {
  id: string;
  name?: string;
  value?: string;
  disabled?: boolean;
  detail?: ReactNode;
  badge?: ReactNode;
}

/** Discovery is advisory: only typing or an explicit selection changes the draft. */
export function EditableModelInput({ options, ready, isFetching, refresh, onOpen, labels, children, controls, details, status, matchFieldWidth,
  value, onValueChange, className, disabled, ...input }: ModelInputProps & {
  options: ModelOption[];
  ready: boolean;
  isFetching: boolean;
  /** Absent when the options come from somewhere this input cannot reload. */
  refresh?: () => Promise<unknown>;
  onOpen?: () => void;
  labels: { choose: string; search: string; refresh?: string; noMatch: string };
  children?: ReactNode;
  details?: ReactNode;
  controls?: ReactNode;
  status?: ReactNode;
  matchFieldWidth?: boolean;
}) {
  const { t } = useTranslation();
  const field = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const needle = search.trim().toLowerCase();
  const matches = options.filter((m) => `${m.id} ${m.name ?? ""}`.toLowerCase().includes(needle));
  return <div className="min-w-0 flex-1 basis-56 space-y-1.5">
    <div ref={field} className="flex items-center gap-1.5">
      <Input {...input} className={className} disabled={disabled} value={value} onChange={(event) => onValueChange(event.target.value)} />
      <Popover open={open} onOpenChange={(next) => { setOpen(next); if (next) onOpen?.(); else setSearch(""); }}>
        {matchFieldWidth && <PopoverAnchor virtualRef={field} />}
        <PopoverTrigger asChild>
          <Button type="button" variant="outline" size="sm" disabled={disabled || !ready} aria-label={labels.choose}>
            {isFetching ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <ChevronDown className="h-4 w-4" />}
          </Button>
        </PopoverTrigger>
        <PopoverContent
          align={matchFieldWidth ? "end" : "start"}
          collisionPadding={matchFieldWidth ? 16 : 6}
          className={cn(
            matchFieldWidth ? "w-[var(--radix-popover-trigger-width)]" : "w-80",
            "max-w-[90vw] max-h-[var(--radix-popover-content-available-height)] space-y-2 overflow-y-auto overscroll-contain p-2",
          )}
        >
          <Input aria-label={labels.search} placeholder={labels.search} value={search} onChange={(event) => setSearch(event.target.value)}
            onKeyDown={onOpen && ((event) => {
              if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
              const items = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="option"]:not(:disabled)');
              if (!items?.length) return;
              event.preventDefault();
              items[event.key === "ArrowDown" ? 0 : items.length - 1].focus();
            })} />
          {(!needle || matches.length > 0) && status}
          {controls}
          <div className="max-h-80 overflow-y-auto overscroll-contain" role="listbox" aria-label={labels.choose} onKeyDown={(event) => {
            if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
            const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('[role="option"]:not(:disabled)'));
            if (!buttons.length) return;
            event.preventDefault();
            const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
            const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
              : index < 0 ? (event.key === "ArrowUp" ? buttons.length - 1 : 0)
              : (index + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
            buttons[next].focus();
          }}>
            {matches.map((m) => <button key={m.id} type="button" role="option" disabled={m.disabled}
              aria-selected={(m.value ?? m.id) === value.trim()} aria-disabled={m.disabled || undefined}
              className="block w-full rounded px-2 py-1.5 text-left text-sm [overflow-wrap:anywhere] enabled:hover:bg-accent focus:bg-accent disabled:cursor-not-allowed disabled:text-muted-foreground disabled:opacity-100"
              onClick={() => { onValueChange(m.value ?? m.id); setOpen(false); setSearch(""); }}>
              <span className="flex items-center justify-between gap-2"><span>{m.name || m.id}</span>{m.badge}</span>
              {m.name && m.id && <span className="block font-mono text-xs text-muted-foreground">{m.id}</span>}
              {m.detail}
            </button>)}
            {!matches.length ? <p className="p-2 text-xs text-muted-foreground">{labels.noMatch}</p> : null}
          </div>
        </PopoverContent>
      </Popover>
      {labels.refresh && <Button type="button" variant="ghost" size="sm" disabled={disabled || !ready || isFetching || !refresh} aria-label={labels.refresh} onClick={() => void refresh?.()}>
        <RefreshCw className="h-4 w-4" />
      </Button>}
      {details && (open ? <span className="h-8 w-8 shrink-0" /> : <DetailPopover label={t("providerBundle.modelDetails")}>
        <div className="font-medium">{t("providerBundle.modelDetails")} · {value}</div>
        {details}
      </DetailPopover>)}
    </div>
    {children}
    {!open && status}
  </div>;
}
