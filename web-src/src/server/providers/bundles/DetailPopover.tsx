import { useEffect, useRef, useState, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { Info } from "lucide-react";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";

/** Hover previews never take focus. Clicking pins the content for touch, selection and copying. */
export function DetailPopover({ label, children, contentClassName }: { label: string; children: ReactNode; contentClassName?: string }) {
  const [mode, setMode] = useState<"closed" | "preview" | "pinned">("closed");
  const timer = useRef<number>();
  const trigger = useRef<HTMLButtonElement>(null);
  const content = useRef<HTMLDivElement>(null);
  // Use the space beside the control in short Share iframes.
  const beside = mode !== "closed" && document.documentElement.classList.contains("embedded-model-policy")
    && (trigger.current?.getBoundingClientRect().left ?? 0) >= 416;
  const cancel = () => window.clearTimeout(timer.current);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  function close() {
    cancel();
    setMode("closed");
  }
  function leave() {
    cancel();
    timer.current = window.setTimeout(() => {
      if (content.current?.contains(document.activeElement)) return;
      setMode((current) => current === "preview" ? "closed" : current);
    }, 240);
  }
  return (
    <Popover open={mode !== "closed"} onOpenChange={(open) => { if (!open) close(); }}>
      <PopoverTrigger asChild>
        <button
          ref={trigger}
          type="button"
          aria-label={label}
          className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring data-[state=open]:bg-muted"
          onPointerEnter={(event) => {
            cancel();
            if (event.pointerType === "mouse" && mode === "closed" && !document.querySelector("[data-policy-detail=pinned]")) {
              timer.current = window.setTimeout(() => setMode("preview"), 220);
            }
          }}
          onPointerLeave={leave}
          onFocus={(event) => {
            if (event.currentTarget.matches(":focus-visible") && mode === "closed") {
              cancel();
              setMode("preview");
            }
          }}
          onKeyDown={(event) => {
            if (event.key === "Tab" && !event.shiftKey && content.current) {
              event.preventDefault();
              content.current.focus();
            }
          }}
          onClick={(event) => {
            event.preventDefault();
            cancel();
            setMode(mode === "pinned" ? "closed" : "pinned");
          }}
        >
          <Info className="h-4 w-4" aria-hidden />
        </button>
      </PopoverTrigger>
      <PopoverContent
        ref={content}
        data-policy-detail={mode}
        aria-label={label}
        side={beside ? "left" : "bottom"}
        align={beside ? "center" : "end"}
        collisionPadding={6}
        className={cn("w-[25rem] max-w-[calc(100vw-12px)] max-h-[min(26rem,var(--radix-popover-content-available-height))] space-y-2 overflow-y-auto overscroll-contain p-3 text-xs leading-relaxed [overflow-wrap:anywhere]", contentClassName)}
        onPointerEnter={cancel}
        onPointerLeave={leave}
        onOpenAutoFocus={(event) => event.preventDefault()}
        onCloseAutoFocus={(event) => event.preventDefault()}
        onEscapeKeyDown={() => trigger.current?.focus()}
      >
        {children}
      </PopoverContent>
    </Popover>
  );
}
