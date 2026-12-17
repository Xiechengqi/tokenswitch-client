import { useQueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { AnimatePresence, motion } from "framer-motion";
import { ArrowLeft, Settings, Share2, ShieldCheck, Terminal } from "lucide-react";

import { Button } from "@/components/ui/button";
import { SettingsPage, type SettingsPageHandle, type SettingsTab } from "@/components/settings/SettingsPage";
import { SharePage } from "@/components/share/SharePage";
import { ServerEvents, ServerEventScope } from "@/hooks/useServerEvent";
import { useOauthQuotaRefreshBridge } from "@/hooks/useOauthQuotaRefreshBridge";
import { useProviderHealthRefreshBridge } from "@/hooks/useProviderHealthRefreshBridge";
import {
  APP_VIEWPORT_PADDING_Y,
  PAGE_HEADER_CONTENT_GAP,
  PAGE_SHELL_CLASS,
  PAGE_SHELL_PADDING_X,
} from "@/lib/layout";
import {
  isEmbeddedServerView,
  requestedSettingsSection,
  requestedServerView,
  resolveInitialServerView,
  SERVER_VIEW_STORAGE_KEY,
  type ServerSettingsSection,
  type ServerView,
} from "@/lib/serverView";
import { cn } from "@/lib/utils";
import { ProviderBundlesPage } from "@/server/providers/bundles/ProviderBundlesPage";

const TerminalPage = lazy(() => import("@/components/terminal/TerminalPage"));

type View = ServerView;

interface ServerAppProps {
  onSignOut: () => void;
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
  // A terminal is a separate surface. A previous tab preference must never attach a shell.
  const [currentView, setCurrentView] = useState<View>(() =>
    resolveInitialServerView(
      false,
      typeof window === "undefined" ? "" : window.location.search,
      typeof window === "undefined" ? null : localStorage.getItem(SERVER_VIEW_STORAGE_KEY),
    ),
  );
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
  const viewClassName = cn(PAGE_SHELL_CLASS, "h-full");

  useEffect(() => {
    // An embedded visit is driven by the query string; letting it write the
    // stored view would change what a standalone tab opens next.
    if (embedded) return;
    localStorage.setItem(SERVER_VIEW_STORAGE_KEY, currentView);
  }, [currentView, embedded]);

  useEffect(() => {
    if (!enableWebTerminal) {
      setTerminal("closed");
    }
  }, [enableWebTerminal]);

  const openSettings = useCallback((tab: SettingsTab) => {
    setSettingsDefaultTab(tab);
    setSettingsSection(null);
    setCurrentView("settings");
  }, []);

  const handleBack = useCallback(() => {
    if (currentView === "settings") {
      settingsPageRef.current?.requestClose();
      return;
    }
    setCurrentView("providers");
  }, [currentView]);

  if (bareTerminal && enableWebTerminal)
    return (
      <Suspense fallback={null}>
        <TerminalPage bare />
      </Suspense>
    );
  const content = (() => {
    if (currentView === "settings") {
      return (
        <SettingsPage
          ref={settingsPageRef}
          open
          embedded={embedded}
          onOpenChange={() => setCurrentView("providers")}
          defaultTab={settingsDefaultTab}
          focusSection={settingsSection}
          onSignOut={onSignOut}
        />
      );
    }
    if (currentView === "shares") {
      return <SharePage defaultApp="claude" onOpenShareSettings={() => openSettings("share")} />;
    }
    return (
      <div className={cn(PAGE_SHELL_PADDING_X, "flex h-full min-h-0 flex-col overflow-y-auto")}>
        <ProviderBundlesPage
          onOpenShareSettings={() => openSettings("share")}
          toolbarActions={
            <div className="flex shrink-0 items-center gap-1">
              <Button
                variant="ghost"
                size="icon"
                onClick={() => openSettings("auth")}
                title={t("settings.tabAuth", { defaultValue: "认证" })}
              >
                <ShieldCheck className="h-4 w-4" />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                onClick={() => setCurrentView("shares")}
                title={t("share.title")}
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
                onClick={() => openSettings("general")}
                title={t("common.settings")}
              >
                <Settings className="h-4 w-4" />
              </Button>
            </div>
          }
        />
      </div>
    );
  })();

  return (
    <div
      className={cn(
        "flex flex-col overflow-hidden bg-background text-foreground selection:bg-primary/30",
        "h-screen",
        APP_VIEWPORT_PADDING_Y,
        PAGE_HEADER_CONTENT_GAP,
      )}
    >
      {currentView !== "providers" ? (
        <header className="sticky top-0 z-50 w-full shrink-0 bg-background/90 backdrop-blur-md">
          <div className={cn(PAGE_SHELL_CLASS, PAGE_SHELL_PADDING_X, "flex min-h-14 items-center gap-2")}>
            <Button variant="outline" size="icon" onClick={handleBack} title={t("common.back")}>
              <ArrowLeft className="h-4 w-4" />
            </Button>
            <h1 className="truncate text-lg font-semibold">
              {currentView === "settings" && t("settings.title")}
              {currentView === "shares" && t("share.title")}
            </h1>
          </div>
        </header>
      ) : null}

      <main className="min-h-0 flex-1 overflow-hidden">
        {/* An iframe may have its animation frames suspended by the browser. */}
        {embedded ? (
          <div key={currentView} className={viewClassName}>
            {content}
          </div>
        ) : (
          <AnimatePresence mode="wait" initial={false}>
            <motion.div
              key={currentView}
              className={viewClassName}
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
            >
              {content}
            </motion.div>
          </AnimatePresence>
        )}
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
