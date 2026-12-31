import { useQueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowUp, ChartColumn, Settings, Share2, Terminal, UserRound, X, type LucideIcon } from "lucide-react";

import { OpenAccountService, type EditAccountService } from "@/components/providers/forms/useAccountRemoval";
import { AuthCenterPanel } from "@/components/settings/AuthCenterPanel";
import { Dialog, DialogClose, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { SettingsPage, type SettingsPageHandle, type SettingsTab } from "@/components/settings/SettingsPage";
import { UsageDashboard } from "@/components/usage/UsageDashboard";
import { SharePage } from "@/components/share/SharePage";
import { ServerEvents, ServerEventScope } from "@/hooks/useServerEvent";
import { useOauthQuotaRefreshBridge } from "@/hooks/useOauthQuotaRefreshBridge";
import { useProviderHealthRefreshBridge } from "@/hooks/useProviderHealthRefreshBridge";
import {
  APP_VIEWPORT_PADDING_Y,
  PAGE_SHELL_CLASS,
  PAGE_SHELL_PADDING_X,
} from "@/lib/layout";
import {
  isEmbeddedServerView,
  requestedSettingsSection,
  requestedServerView,
  SERVER_VIEW_QUERY_PARAM,
  SERVER_SETTINGS_SECTION_PARAM,
  SERVICE_ALERTS_SETTINGS_SECTION,
  type ServerSettingsSection,
} from "@/lib/serverView";
import type { UsageEntry } from "@/types/usage";
import { cn } from "@/lib/utils";
import { ProviderBundlesPage, type ResolveShareService } from "@/server/providers/bundles/ProviderBundlesPage";

const TerminalPage = lazy(() => import("@/components/terminal/TerminalPage"));

type Panel =
  | { kind: "auth" | "shares" }
  | { kind: "usage"; initial?: UsageEntry }
  | { kind: "settings"; tab?: SettingsTab; section?: ServerSettingsSection | null };

const navButtonClass = "h-11 min-w-0 flex-1 flex-col gap-1 p-0 text-[11px] leading-4 md:h-9 md:flex-none md:flex-row md:px-2 md:text-xs lg:gap-2 lg:px-3 lg:text-sm";

interface ServerAppProps {
  onSignOut?: () => void;
  enableWebTerminal?: boolean;
}

export default function ServerApp(props: ServerAppProps) {
  const queries = useQueryClient();
  const [events] = useState(() => new ServerEvents(queries));
  return (
    <ServerEventScope.Provider value={events}>
      <Console {...props} />
    </ServerEventScope.Provider>
  );
}

function Console({ onSignOut, enableWebTerminal = true }: ServerAppProps) {
  const { t } = useTranslation();
  useOauthQuotaRefreshBridge();
  useProviderHealthRefreshBridge();
  const scrollArea = useRef<HTMLElement>(null);
  const [showBackToTop, setShowBackToTop] = useState(false);
  const [launch] = useState(
    () =>
      typeof window !== "undefined" &&
      enableWebTerminal &&
      requestedServerView(window.location.search) === "terminal",
  );
  const [bareTerminal] = useState(
    () => launch && isEmbeddedServerView(window.location.search) && window.parent !== window,
  );
  const [terminal, setTerminal] = useState<"open" | "minimized" | "closed">(launch ? "open" : "closed");
  const [panel, setPanel] = useState<Panel | null>(() => {
    const search = typeof window === "undefined" ? "" : window.location.search;
    const view = requestedServerView(search);
    if (view === "settings") return { kind: view, section: requestedSettingsSection(search) };
    return view === "shares" || view === "usage" ? { kind: view } : null;
  });
  const opener = useRef<HTMLElement | null>(null);
  const settingsPageRef = useRef<SettingsPageHandle>(null);
  const [embedded] = useState(() =>
    typeof window === "undefined" ? false : isEmbeddedServerView(window.location.search),
  );
  useEffect(() => {
    if (!enableWebTerminal) {
      setTerminal("closed");
    }
  }, [enableWebTerminal]);

  const openPanel = useCallback((next: Panel) => {
    if (!panel && document.activeElement instanceof HTMLElement) {
      opener.current = document.activeElement;
    }
    setPanel(next);
  }, [panel]);

  const closePanel = () => {
    setPanel(null);
    const view = requestedServerView(window.location.search);
    if (view === "settings" || view === "shares" || view === "usage") {
      const url = new URL(window.location.href);
      url.searchParams.delete(SERVER_VIEW_QUERY_PARAM);
      if (view === "settings") url.searchParams.delete(SERVER_SETTINGS_SECTION_PARAM);
      window.history.replaceState(window.history.state, "", url);
    }
  };

  const titles = {
    auth: t("settings.tabAuth", { defaultValue: "账号" }),
    shares: t("share.title"),
    usage: t("usage.title"),
    settings: t("settings.title"),
  };

  const panelButton = (kind: Panel["kind"], Icon: LucideIcon) => (
    <Button variant="ghost" className={navButtonClass} aria-haspopup="dialog" onClick={() => openPanel({ kind })}>
      <Icon className="size-4" />
      {titles[kind]}
    </Button>
  );

  if (bareTerminal && enableWebTerminal)
    return (
      <Suspense fallback={null}>
        <TerminalPage bare />
      </Suspense>
    );

  const renderPanel = (resolveService: ResolveShareService, editService: EditAccountService, troubleCount: number, showTrouble: () => void) => panel && (
    <OpenAccountService.Provider value={(bundle, repair) => {
      closePanel();
      editService(bundle, repair);
    }}>
    <Dialog
      open
      onOpenChange={(open) => {
        if (open) return;
        if (panel.kind === "settings") settingsPageRef.current?.requestClose();
        else closePanel();
      }}
    >
      <DialogContent
        aria-describedby={undefined}
        className={cn(
          "max-h-[90dvh] w-[calc(100%-1rem)] overflow-hidden rounded-xl",
          (panel.kind === "settings" || panel.kind === "usage") && "h-[90dvh]",
          panel.kind === "auth" ? "max-w-3xl" : "max-w-6xl",
        )}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          opener.current?.focus({ preventScroll: true });
        }}
      >
        <DialogHeader className="flex-row items-center justify-between gap-3 space-y-0 px-4 py-3 sm:px-6 lg:px-8">
          <DialogTitle>{titles[panel.kind]}</DialogTitle>
          <DialogClose asChild>
            <Button variant="ghost" size="icon" aria-label={t("common.close")}>
              <X className="size-4" />
            </Button>
          </DialogClose>
        </DialogHeader>
        {panel.kind === "auth" && (
          <div className={cn(PAGE_SHELL_PADDING_X, "min-h-0 min-w-0 overflow-y-auto py-4")}>
            <AuthCenterPanel serverMode />
          </div>
        )}
        {panel.kind === "shares" && (
          <SharePage
            resolveService={resolveService}
            onCloseOverview={closePanel}
            onOpenShareSettings={() => openPanel({ kind: "settings", tab: "share" })}
          />
        )}
        {panel.kind === "usage" && (
          <div className={cn(PAGE_SHELL_PADDING_X, "min-h-0 min-w-0 flex-1 overflow-y-auto py-4")}>
            <UsageDashboard initial={panel.initial} />
          </div>
        )}
        {panel.kind === "settings" && (
          <div className="min-h-0 flex-1 py-4">
            <SettingsPage
              ref={settingsPageRef}
              open
              embedded={embedded}
              onOpenChange={closePanel}
              troubleCount={troubleCount}
              onViewTrouble={() => {
                showTrouble();
                if (scrollArea.current) scrollArea.current.scrollTop = 0;
              }}
              defaultTab={panel.tab}
              focusSection={panel.section}
              onSignOut={onSignOut}
            />
          </div>
        )}
      </DialogContent>
    </Dialog>
    </OpenAccountService.Provider>
  );

  return (
    <div className="flex h-dvh flex-col overflow-hidden bg-background text-foreground selection:bg-primary/30">
      <main
        ref={scrollArea}
        className="scrollbar-hidden min-h-0 flex-1 scroll-pt-24 overflow-y-auto md:scroll-pt-28"
        onScroll={event => setShowBackToTop(event.currentTarget.scrollTop > 0)}
      >
        <div className={cn(PAGE_SHELL_CLASS, PAGE_SHELL_PADDING_X, APP_VIEWPORT_PADDING_Y, "min-h-full")}>
          <ProviderBundlesPage
            renderOverview={panel ? renderPanel : undefined}
            onOpenUsage={initial => openPanel({ kind: "usage", initial })}
            onOpenShareSettings={() => openPanel({ kind: "settings", tab: "share" })}
            onOpenAlertSettings={() => openPanel({ kind: "settings", section: SERVICE_ALERTS_SETTINGS_SECTION })}
            backToTop={showBackToTop && !panel && (
              <Button
                type="button"
                variant="outline"
                size="icon"
                className={cn(
                  "fixed right-4 z-30 size-11 rounded-full bg-background shadow-md sm:right-6",
                  terminal === "minimized" ? "bottom-24" : "bottom-[max(1rem,env(safe-area-inset-bottom))]",
                )}
                title={t("common.backToTop")}
                aria-label={t("common.backToTop")}
                onClick={() => scrollArea.current?.scrollTo({
                  top: 0,
                  behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth",
                })}
              >
                <ArrowUp className="size-5" />
              </Button>
            )}
            toolbarActions={
              <nav aria-label={t("common.navigation")} className="-mx-3 flex md:mx-0 md:gap-1">
                {panelButton("auth", UserRound)}
                {panelButton("shares", Share2)}
                {panelButton("usage", ChartColumn)}
                {enableWebTerminal && (
                  <Button
                    variant="ghost"
                    className={cn(navButtonClass, terminal !== "closed" && "bg-muted text-primary")}
                    data-terminal-launch
                    aria-pressed={terminal !== "closed"}
                    onClick={() => setTerminal(terminal === "open" ? "minimized" : "open")}
                  >
                    <Terminal className="size-4" />
                    {t("terminal.nav")}
                  </Button>
                )}
                {panelButton("settings", Settings)}
              </nav>
            }
          />
        </div>
      </main>
      {enableWebTerminal && terminal !== "closed" && (
        <Suspense fallback={null}>
          <TerminalPage
            minimized={terminal === "minimized"}
            onMinimize={(value) => setTerminal(value ? "minimized" : "open")}
            onClose={() => setTerminal("closed")}
          />
        </Suspense>
      )}
    </div>
  );
}
