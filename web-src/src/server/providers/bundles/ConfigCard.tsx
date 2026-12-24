import { createContext, useContext } from "react";
import { ChevronRight } from "lucide-react";

import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { cn } from "@/lib/utils";

/**
 * Inside a section that is already one screen of its own, a card has nothing to
 * fold away: it becomes a plain titled panel.
 */
const FlatCards = createContext(false);
export const FlatCardsProvider = FlatCards.Provider;

/** False while the section a field belongs to is mounted but not on screen. */
export const SectionVisible = createContext(true);

/**
 * One collapsible block of the Provider configuration page. The page used to be six
 * equally-weighted sections with no container, so nothing could be closed and nothing
 * announced its own state; a card can say "here is what you already chose" in one line
 * while folded, which is what most of these blocks are doing most of the time.
 */
export function ConfigCard({
  id,
  title,
  icon,
  summary,
  wrapSummary,
  status,
  open,
  onOpenChange,
  children,
}: {
  id: string;
  title: string;
  icon?: React.ReactNode;
  /** Collapsed-state one-liner: the current answer, not a description of the card. */
  summary?: React.ReactNode;
  wrapSummary?: boolean;
  status?: React.ReactNode;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  children: React.ReactNode;
}) {
  const flat = useContext(FlatCards);
  if (flat) {
    return (
      <section aria-labelledby={id} className="min-w-0 rounded-lg border bg-card">
        <div className="flex min-h-12 flex-wrap items-center gap-2 border-b px-4 py-2.5">
          {icon}
          <h2 id={id} tabIndex={-1} className="min-w-0 flex-1 text-sm font-semibold focus-visible:outline-none">
            {title}
          </h2>
          {status ? <div className="shrink-0">{status}</div> : null}
        </div>
        <div className="min-w-0 p-4 sm:p-5">
          {/* A card inside this panel folds as usual. */}
          <FlatCards.Provider value={false}>{children}</FlatCards.Provider>
        </div>
      </section>
    );
  }
  return (
    <Collapsible open={open} onOpenChange={onOpenChange} className="min-w-0 rounded-lg border bg-card">
      <div className="flex items-center gap-2 pr-3">
        <CollapsibleTrigger asChild>
          <button
            type="button"
            id={id}
            className={cn(
              "flex min-w-0 flex-1 items-center gap-2 rounded-lg px-3 py-3 text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
              wrapSummary && "flex-wrap",
            )}
          >
            <ChevronRight
              className={cn(
                "h-4 w-4 shrink-0 text-muted-foreground transition-transform",
                open && "rotate-90",
              )}
            />
            {icon}
            <span className="min-w-0 text-sm font-semibold [overflow-wrap:anywhere]">{title}</span>
            {!open && summary ? (
              <span
                className={cn(
                  "min-w-0 text-xs text-muted-foreground",
                  wrapSummary
                    ? "basis-full [overflow-wrap:anywhere] pl-6 sm:flex-1 sm:basis-auto sm:pl-0"
                    : "truncate",
                )}
              >
                {summary}
              </span>
            ) : null}
          </button>
        </CollapsibleTrigger>
        {status ? <div className="shrink-0">{status}</div> : null}
      </div>
      <CollapsibleContent>
        <div className="min-w-0 border-t px-3 py-4 sm:px-4">{children}</div>
      </CollapsibleContent>
    </Collapsible>
  );
}
