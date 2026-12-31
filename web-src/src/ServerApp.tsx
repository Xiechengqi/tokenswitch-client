import { useQueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowUp, Settings, Share2, ShieldCheck, Terminal, X } from "lucide-react";

import { OpenAccountService, type EditAccountService } from "@/components/providers/forms/useAccountRemoval";
import { AuthCenterPanel } from "@/components/settings/AuthCenterPanel";
import { Dialog, DialogClose, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { SettingsPage, type SettingsPageHandle, type SettingsTab } from "@/components/settings/SettingsPage";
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

type Panel = "auth" | "shares" | "settings";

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
    const view = requestedServerView(typeof window === "undefined" ? "" : window.location.search);
    return view === "settings" || view === "shares" ? view : null;
  });
  const opener = useRef<HTMLElement | null>(null);
  const [usageEntry, setUsageEntry] = useState<UsageEntry>();
  const [settingsDefaultTab, setSettingsDefaultTab] = useState<SettingsTab>("general");
  // `?view=settings&section=server-storage` scrolls to that section once;
  // opening Settings from the toolbar clears it.
  const [settingsSection, setSettingsSection] = useState<ServerSettingsSection | null>(() =>
    typeof window === "undefined" ? null : requestedSettingsSection(window.location.search),
  );
  const settingsPageRef = useRef<SettingsPageHandle>(null);
  const [embedded] = useState(() =>
    typeof window === "undefined" ? false : isEmbeddedServerView(window.location.search),
  );
  useEffect(() => {
    if (!enableWebTerminal) {
      setTerminal("closed");
    }
  }, [enableWebTerminal]);

  const openPanel = useCallback((
    next: Panel, tab: SettingsTab = "general", entry?: UsageEntry, section: ServerSettingsSection | null = null,
  ) => {
    if (!panel && document.activeElement instanceof HTMLElement) {
      opener.current = document.activeElement;
    }
    setUsageEntry(entry);
    setSettingsDefaultTab(tab);
    setSettingsSection(section);
    setPanel(next);
  }, [panel]);

  const closePanel = () => {
    setPanel(null);
    const view = requestedServerView(window.location.search);
    if (view === "settings" || view === "shares") {
      const url = new URL(window.location.href);
      url.searchParams.delete(SERVER_VIEW_QUERY_PARAM);
      if (view === "settings") url.searchParams.delete(SERVER_SETTINGS_SECTION_PARAM);
      window.history.replaceState(window.history.state, "", url);
    }
  };

  const titles = {
    auth: t("settings.tabAuth", { defaultValue: "账号" }),
    shares: t("share.title"),
    settings: t("settings.title"),
  };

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
        if (panel === "settings") settingsPageRef.current?.requestClose();
        else closePanel();
      }}
    >
      <DialogContent
        aria-describedby={undefined}
        className={cn(
          "max-h-[90dvh] w-[calc(100%-1rem)] overflow-hidden rounded-xl",
          panel === "settings" && "h-[90dvh]",
          panel === "auth" ? "max-w-3xl" : "max-w-6xl",
        )}
        onCloseAutoFocus={(event) => {
          event.preventDefault();
          opener.current?.focus({ preventScroll: true });
        }}
      >
        <DialogHeader className="flex-row items-center justify-between gap-3 space-y-0 px-4 py-3 sm:px-6 lg:px-8">
          <DialogTitle>{titles[panel]}</DialogTitle>
          <DialogClose asChild>
            <Button variant="ghost" size="icon" aria-label={t("common.close")}>
              <X className="size-4" />
            </Button>
          </DialogClose>
        </DialogHeader>
        {panel === "auth" && (
          <div className={cn(PAGE_SHELL_PADDING_X, "min-h-0 min-w-0 overflow-y-auto py-4")}>
            <AuthCenterPanel serverMode />
          </div>
        )}
        {panel === "shares" && (
          <SharePage
            resolveService={resolveService}
            onCloseOverview={closePanel}
            onOpenShareSettings={() => openPanel("settings", "share")}
          />
        )}
        {panel === "settings" && (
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
              defaultTab={settingsDefaultTab}
              usageEntry={usageEntry}
              focusSection={settingsSection}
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
        className="scrollbar-hidden min-h-0 flex-1 overflow-y-auto"
        onScroll={event => setShowBackToTop(event.currentTarget.scrollTop > 0)}
      >
        <div className={cn(PAGE_SHELL_CLASS, PAGE_SHELL_PADDING_X, APP_VIEWPORT_PADDING_Y, "min-h-full")}>
          <ProviderBundlesPage
            renderOverview={panel ? renderPanel : undefined}
            onOpenUsage={entry => openPanel("settings", "usage", entry)}
            onOpenShareSettings={() => openPanel("settings", "share")}
            onOpenAlertSettings={() => openPanel("settings", "general", undefined, SERVICE_ALERTS_SETTINGS_SECTION)}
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
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  variant="ghost"
                  size="icon"
                  onClick={() => openPanel("auth")}
                  aria-haspopup="dialog"
                  aria-label={titles.auth}
                  title={titles.auth}
                >
                  <ShieldCheck className="h-4 w-4" />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  onClick={() => openPanel("shares")}
                  aria-haspopup="dialog"
                  aria-label={titles.shares}
                  title={titles.shares}
                >
                  <Share2 className="h-4 w-4" />
                </Button>
                {enableWebTerminal ? (
                  <Button
                    variant="ghost"
                    size="icon"
                    className={terminal !== "closed" ? "bg-muted text-primary" : undefined}
                    data-terminal-launch
                    aria-pressed={terminal !== "closed"}
                    onClick={() => setTerminal(terminal === "open" ? "minimized" : "open")}
                    title={t("terminal.nav")}
                  >
                    <Terminal className="h-4 w-4" />
                  </Button>
                ) : null}
                <Button
                  variant="ghost"
                  size="icon"
                  onClick={() => openPanel("settings")}
                  aria-haspopup="dialog"
                  aria-label={t("common.settings")}
                  title={t("common.settings")}
                >
                  <Settings className="h-4 w-4" />
                </Button>
              </div>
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
