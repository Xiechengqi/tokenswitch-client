import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";

import { cn } from "@/lib/utils";
import { StatusDot, type ReadinessTone } from "./StatusDot";

export const EDITOR_SECTIONS = ["connection", "models", "access", "health", "advanced"] as const;
export type EditorSection = (typeof EDITOR_SECTIONS)[number];

export interface EditorSectionState {
  tone: ReadinessTone;
  /** The current answer in a few words, shown where there is room. */
  summary?: string;
}

/**
 * The editor's sections with their state. A column beside the form on wide
 * screens, one scrolling strip above it on a phone.
 */
export function EditorSectionNav({
  current,
  sections,
  onSelect,
}: {
  current: EditorSection;
  sections: Record<EditorSection, EditorSectionState>;
  onSelect: (section: EditorSection) => void;
}) {
  const { t } = useTranslation();
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    // Only the strip itself moves; the page keeps its position.
    const strip = list.current;
    const tab = strip?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!strip || !tab || strip.scrollWidth <= strip.clientWidth) return;
    strip.scrollTo?.({
      left: tab.offsetLeft - (strip.clientWidth - tab.offsetWidth) / 2,
      behavior: "smooth",
    });
  }, [current]);

  return (
    <div
      ref={list}
      role="tablist"
      aria-label={t("providerSetup.sections")}
      className="relative -mx-1 flex min-w-0 gap-1 overflow-x-auto px-1 pb-1 [scrollbar-width:none] md:sticky md:top-4 md:mx-0 md:flex-col md:self-start md:overflow-visible md:p-0 [&::-webkit-scrollbar]:hidden"
      onKeyDown={(event) => {
        const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
        const last = EDITOR_SECTIONS.length - 1;
        const index = EDITOR_SECTIONS.indexOf(current);
        const next =
          event.key === "Home"
            ? 0
            : event.key === "End"
              ? last
              : step
                ? (index + step + last + 1) % (last + 1)
                : undefined;
        if (next === undefined) return;
        event.preventDefault();
        onSelect(EDITOR_SECTIONS[next]);
        event.currentTarget
          .querySelector<HTMLButtonElement>("#bundle-nav-" + EDITOR_SECTIONS[next])
          ?.focus({ preventScroll: true });
      }}
    >
      {EDITOR_SECTIONS.map((section) => {
        const { tone, summary } = sections[section];
        const selected = section === current;
        return (
          <button
            key={section}
            id={"bundle-nav-" + section}
            type="button"
            role="tab"
            aria-selected={selected}
            aria-controls={selected ? "bundle-panel-" + section : undefined}
            tabIndex={selected ? 0 : -1}
            onClick={() => onSelect(section)}
            className={cn(
              "flex min-h-10 shrink-0 items-center gap-2 rounded-md px-3 py-2 text-left text-sm transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring md:w-full md:items-start",
              selected
                ? "bg-accent font-medium text-foreground"
                : "text-muted-foreground hover:bg-muted/60 hover:text-foreground",
            )}
          >
            <StatusDot tone={tone} className="md:mt-[7px]" />
            <span className="min-w-0 flex-1">
              <span className="block whitespace-nowrap">{t("providerSetup.section." + section)}</span>
              {summary && (
                <span
                  className="hidden truncate text-xs font-normal text-muted-foreground md:block"
                  title={summary}
                >
                  {summary}
                </span>
              )}
              {tone !== "off" && tone !== "ready" && (
                <span className="sr-only">{t("providerSetup.needsAttention")}</span>
              )}
            </span>
          </button>
        );
      })}
    </div>
  );
}
