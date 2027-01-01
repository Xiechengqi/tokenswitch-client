import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Loader2, Network } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { EmbeddedModelPolicy, policyEmbedTarget } from "@/server/providers/bundles/EmbeddedModelPolicy";
import ServerApp from "@/ServerApp";
import { changeLanguage, getInitialLanguage, normalizeLanguage, prefetchLanguage } from "@/i18n";
import { routerHome } from "@/lib/serverView";
import { ClientWebLoginPage, ROUTER_SIGN_IN_PATH } from "@/components/ClientWebLoginPage";
import { LoginPanel } from "@/components/LoginPanel";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { isRemoteWebMode } from "@/lib/api/auth";
import { getWebRuntimeContext, readToken, WebRuntimeContext, writeToken } from "@/lib/runtime";
import { clearRouterSessionTokens, SERVER_AUTH_EXPIRED_EVENT, usingApiToken } from "@/lib/routerAuth";
import { cn } from "@/lib/utils";
import { clearEmbeddedSession, initializeEmbeddedAuth, isTenantWindow, reportTenantReady } from "@/lib/embeddedAuth";
import { OWNER_SCOPE, WorkspaceScope, type WorkspaceScopeValue } from "@/lib/workspaceScope";

import { CLIENT_MOVED_EVENT, type OtherInstallation } from "@/lib/backupFiles";
import { CLIENT_STOPPING, type ClientResult } from "@/lib/clientLifecycle";
import { ClientStopResult } from "@/components/settings/ClientLifecycleSettings";
import { initializeClientBinding } from "@/lib/clientBinding";

export default function App() {
  const [result, setResult] = useState<{ operation: ClientResult; home?: string }>();
  const [moved, setMoved] = useState<OtherInstallation>();
  const queryClient = useQueryClient();
  useEffect(() => {
    function signOut() {
      queryClient.clear();
      writeToken(null);
      if (isRemoteWebMode()) clearRouterSessionTokens();
    }
    function stopped(event: Event) {
      const { home, ...operation } = (event as CustomEvent<ClientResult & { home?: string }>).detail;
      setResult({ operation, home });
      signOut();
    }
    function becameOther(event: Event) {
      setMoved((event as CustomEvent<OtherInstallation>).detail);
      signOut();
    }
    window.addEventListener(CLIENT_STOPPING, stopped);
    window.addEventListener(CLIENT_MOVED_EVENT, becameOther);
    return () => {
      window.removeEventListener(CLIENT_STOPPING, stopped);
      window.removeEventListener(CLIENT_MOVED_EVENT, becameOther);
    };
  }, [queryClient]);
  if (moved) return <ClientMoved original={moved} />;
  return result ? <ClientStopResult result={result.operation} home={result.home} /> : <ClientConsole />;
}

/** Shown while the Client restarts as the installation a backup came from. */
function ClientMoved({ original }: { original: OtherInstallation }) {
  const { t } = useTranslation();
  return (
    <EmptyState
      className="p-6 text-center"
      title={t("settings.backupManager.moved.title")}
      value={t("settings.backupManager.moved.text")}
    >
      {original.ownerEmail && (
        <span className="[overflow-wrap:anywhere]">
          {t("settings.backupManager.moved.account", { email: original.ownerEmail })}
        </span>
      )}
      {original.url && (
        <>
          <span className="[overflow-wrap:anywhere]">
            {t("settings.backupManager.originalUrl", { url: original.url })}
          </span>
          <Button asChild variant="outline">
            <a href={original.url} target="_top" rel="noopener noreferrer">
              {t("settings.backupManager.moved.open")}
            </a>
          </Button>
        </>
      )}
      <span>{t("settings.backupManager.moved.failed")}</span>
    </EmptyState>
  );
}

function ClientConsole() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [policyTarget] = useState(policyEmbedTarget);
  const [preferredLanguage] = useState(() => policyTarget?.language ?? getInitialLanguage());
  const [context, setContext] = useState<WebRuntimeContext | null>(null);
  const [transferredTo, setTransferredTo] = useState("");
  const [signedOut, setSignedOut] = useState(false);
  const [error, setError] = useState("");
  const generation = useRef(0);
  const workspace = useRef<string | null>(null);
  const [workspaceEpoch, setWorkspaceEpoch] = useState(0);
  const backgroundRefresh = useRef<Promise<WebRuntimeContext> | null>(null);
  const loadContext = useCallback(async (background = false) => {
    const current = ++generation.current;
    try {
      if (isRemoteWebMode() && !isTenantWindow()) await initializeClientBinding();
      await initializeEmbeddedAuth();
      const next = await getWebRuntimeContext();
      if (current === generation.current) {
        // Apply the active workspace's saved language before mounting the
        // console. A policy editor has its own locale supplied by its parent.
        if (!background) {
          const saved = next.mode === "local-admin" && next.runtime?.language;
          await changeLanguage(policyTarget?.language ?? (saved ? normalizeLanguage(saved) : undefined));
          if (current !== generation.current) return next;
        }
        const identity = next.mode === "local-admin" && next.status !== "workspace_leased"
          ? JSON.stringify([next.workspaceRole, next.leaseId, next.tenantEmail, next.auth?.ownerEmail])
          : null;
        if (workspace.current !== identity) {
          if (workspace.current !== null) queryClient.clear();
          workspace.current = identity;
          setWorkspaceEpoch((epoch) => epoch + 1);
        }
        setContext(next);
        setError("");
      }
      return next;
    } catch (cause) {
      if (!background && current === generation.current) {
        await changeLanguage(preferredLanguage);
        if (current === generation.current) {
          setError((cause as { status?: number })?.status === 403
            ? "operationError.forbidden" : "server.common.loadFailed");
        }
      }
      throw cause;
    }
  }, [policyTarget, preferredLanguage, queryClient]);

  const refreshContext = useCallback((background = false) => {
    if (!background) {
      backgroundRefresh.current = null;
      setError("");
      return loadContext();
    }
    if (backgroundRefresh.current) return backgroundRefresh.current;
    const task = loadContext(true).finally(() => {
      if (backgroundRefresh.current === task) backgroundRefresh.current = null;
    });
    backgroundRefresh.current = task;
    return task;
  }, [loadContext]);

  useEffect(() => {
    prefetchLanguage(preferredLanguage);
    void refreshContext().catch(() => {});
    const expire = (e: Event) => {
      generation.current++;
      workspace.current = null;
      backgroundRefresh.current = null;
      queryClient.clear();
      setError("");
      // A lease may use the physical Client hostname. Keep only the role for
      // the sign-in screen, never the previous workspace or its credentials.
      setContext(previous => ({
        mode: "client-login",
        workspaceRole: previous?.workspaceRole,
        status: (e as CustomEvent).detail === "lease_ended" ? "lease_ended" : "auth-required",
      }));
    };
    window.addEventListener(SERVER_AUTH_EXPIRED_EVENT, expire);
    return () => {
      generation.current++;
      window.removeEventListener(SERVER_AUTH_EXPIRED_EVENT, expire);
    };
  }, [preferredLanguage, queryClient, refreshContext]);
  useEffect(() => {
    const localLogin = context?.mode === "client-login" && context.status === "auth-required"
      && !isRemoteWebMode() && !isTenantWindow() && context.workspaceRole !== "tenant";
    if (context?.mode !== "local-admin" && !localLogin) return;
    const refresh = () => {
      if (!context.marketListed && document.visibilityState === "hidden") return;
      void refreshContext(true).catch(() => {});
    };
    const timer = window.setInterval(refresh, localLogin ? 10_000 : context.marketListed ? 25_000 : 60_000);
    window.addEventListener("focus", refresh);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", refresh);
    };
  }, [context?.mode, context?.status, context?.workspaceRole, context?.marketListed, refreshContext]);
  const tenant = context?.workspaceRole === "tenant";
  const signOut = useCallback(() => {
    if (tenant) {
      clearEmbeddedSession();
    } else if (isRemoteWebMode()) {
      clearRouterSessionTokens();
      setSignedOut(true);
    } else {
      writeToken(null);
    }
    // Cancel pending context reads and clear workspace data without another
    // automatic sign-in through the Router's still-active parent session.
    window.dispatchEvent(new CustomEvent(SERVER_AUTH_EXPIRED_EVENT));
  }, [tenant]);
  const ownerTransferred = useCallback((email: string) => {
    // Stop background reads even if the settings page has already unmounted.
    generation.current++;
    backgroundRefresh.current = null;
    queryClient.clear();
    setContext(null);
    setTransferredTo(email);
  }, [queryClient]);
  function switchAccount() {
    setTransferredTo("");
    signOut();
    // Keep the signed-out page as a fallback if navigation is blocked.
    if (window.top === window) window.location.replace(ROUTER_SIGN_IN_PATH);
    else window.open(ROUTER_SIGN_IN_PATH, "_blank", "noopener,noreferrer");
  }
  // Both roles get the same console; panels read the scope to switch to the
  // tenant endpoints or to lock host-only controls in place.
  const scope = useMemo<WorkspaceScopeValue>(() => {
    if (context?.workspaceRole === "tenant")
      return {
        role: "tenant",
        routerHome: routerHome(context.router),
        commands: new Set(context.commands?.map((c) => c.name)),
        leaseId: context.leaseId,
        configDir: context.runtime?.configDir,
        leaseExpiresAt: context.leaseExpiresAt,
        tenantEmail: context.tenantEmail ?? null,
      };
    return {
      ...OWNER_SCOPE,
      ownerEmail: context?.auth?.ownerEmail,
      onOwnerTransferred: (context?.ownerChangeRequiresLogin ?? (isRemoteWebMode() && !context?.localOwner))
        ? ownerTransferred : undefined,
      canManageProcess: context?.canManageProcess === true && (!isRemoteWebMode() || !usingApiToken()),
      routerHome: routerHome(context?.router),
      marketListed: context?.marketListed,
      configDir: context?.runtime?.configDir,
    };
  }, [context, ownerTransferred]);
  useEffect(() => {
    if (!error && !policyTarget && context?.mode === "local-admin" &&
        context.workspaceRole === "tenant" && context.leaseId && context.status !== "workspace_leased")
      reportTenantReady(context.leaseId);
  }, [context, error, policyTarget]);
  if (policyTarget && (context || error)) {
    return <WorkspaceScope.Provider value={scope}>
      <EmbeddedModelPolicy key={workspaceEpoch} target={policyTarget}
        authorized={!error && context?.mode === "local-admin" && context.status !== "workspace_leased"} />
    </WorkspaceScope.Provider>;
  }
  if (transferredTo) {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) switchAccount(); }}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle className="[overflow-wrap:anywhere]">
              {t("share.ownerChange.success", { email: transferredTo })}
            </DialogTitle>
            <DialogDescription>{t("share.ownerChange.signInHelp")}</DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button onClick={switchAccount}>{t("share.ownerChange.signIn")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    );
  }
  if (error)
    return (
      <EmptyState title={t("common.error")} value={t(error)}>
        <Button onClick={() => void refreshContext().catch(() => {})}>{t("lease.retry")}</Button>
      </EmptyState>
    );
  if (!context) return (
    <main className="grid min-h-dvh place-items-center text-muted-foreground" aria-busy="true">
      <Loader2 className="size-6 animate-spin" aria-hidden="true" />
    </main>
  );
  if (context.status === "client-web-forbidden" && !tenant) {
    return (
      <EmptyState
        title={t("server.auth.clientWeb.loginTitle")}
        value={context.loginEmail
          ? t("share.ownerChange.denied", { email: context.loginEmail })
          : t("share.ownerChange.deniedUnknown")}
        className="p-6 text-center [overflow-wrap:anywhere]"
      >
        <Button onClick={switchAccount}>{t("share.ownerChange.switchAccount")}</Button>
      </EmptyState>
    );
  }
  if (context.status === "workspace_leased") {
    return <EmptyState title={t("lease.title")} value={t("lease.ownerLocked")}>
      <Button variant="outline" onClick={() => void refreshContext().catch(() => {})}>{t("lease.retry")}</Button>
    </EmptyState>;
  }
  if (context.mode !== "local-admin") {
    if (isTenantWindow() || context.workspaceRole === "tenant") {
      const ended = context.status === "lease_ended";
      return (
        <EmptyState
          title={t(ended ? "lease.ended" : "lease.signIn")}
          value={t(ended ? "lease.endedHelp" : "lease.routerHelp")}
        >
          <Button asChild variant="outline">
            <a
              href={context.openUrl || "/"}
              target={window.parent === window ? "_self" : "_blank"}
              rel="noopener noreferrer"
            >
              {t("lease.reenter")}
            </a>
          </Button>
        </EmptyState>
      );
    }
    return isRemoteWebMode() ? (
      <ClientWebLoginPage signedOut={signedOut} />
    ) : (
      <LoginPanel context={context} onAuthenticated={refreshContext} />
    );
  }
  // Router owners sign out on the Router. Older direct Clients can omit
  // localOwner, so only fall back to a credential actually held here.
  const independentLogin = context.localOwner === true ||
    (isRemoteWebMode() ? usingApiToken() : context.localOwner == null && !!readToken());
  return (
    <WorkspaceScope.Provider value={scope}>
      {/* A new lease remounts the console so no state leaks between tenants. */}
      <ServerApp
        key={workspaceEpoch}
        onSignOut={tenant || independentLogin ? signOut : undefined}
        enableWebTerminal={!tenant && context.runtime?.enableWebTerminal !== false}
      />
    </WorkspaceScope.Provider>
  );
}
function EmptyState({
  title,
  value,
  className,
  children,
}: {
  title: string;
  value: string;
  className?: string;
  children?: React.ReactNode;
}) {
  return (
    <main className="panel">
      <div className={cn("empty-state", className)}>
        <Network size={24} />
        <h1 className="font-semibold">{title}</h1>
        <span>{value}</span>
        {children}
      </div>
    </main>
  );
}
