import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Network } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { EmbeddedModelPolicy, policyEmbedTarget } from "@/server/providers/bundles/EmbeddedModelPolicy";
import ServerApp from "@/ServerApp";
import i18n, { normalizeLanguage } from "@/i18n";
import { isEmbeddedServerView, routerHome } from "@/lib/serverView";
import { ClientWebLoginPage } from "@/components/ClientWebLoginPage";
import { LoginPanel } from "@/components/LoginPanel";
import { Button } from "@/components/ui/button";
import { isRemoteWebMode } from "@/lib/api/auth";
import { getWebRuntimeContext, WebRuntimeContext, writeToken } from "@/lib/runtime";
import { clearRouterSessionTokens, SERVER_AUTH_EXPIRED_EVENT } from "@/lib/routerAuth";
import { PasswordPrompt } from "@/components/PasswordPrompt";
import { clearEmbeddedSession, initializeEmbeddedAuth, isTenantWindow, reportTenantReady } from "@/lib/embeddedAuth";
import { OWNER_SCOPE, WorkspaceScope, type WorkspaceScopeValue } from "@/lib/workspaceScope";

import { CLIENT_STOPPING, type ClientResult } from "@/lib/clientLifecycle";
import { ClientStopResult } from "@/components/settings/ClientLifecycleSettings";
import { initializeClientBinding } from "@/lib/clientBinding";
import { usingApiToken } from "@/lib/routerAuth";

export default function App() {
  const [result, setResult] = useState<{ operation: ClientResult; home?: string }>();
  const queryClient = useQueryClient();
  useEffect(() => {
    function stopped(event: Event) {
      const { home, ...operation } = (event as CustomEvent<ClientResult & { home?: string }>).detail;
      setResult({ operation, home });
      queryClient.clear();
      writeToken(null);
      if (isRemoteWebMode()) clearRouterSessionTokens();
    }
    window.addEventListener(CLIENT_STOPPING, stopped);
    return () => window.removeEventListener(CLIENT_STOPPING, stopped);
  }, [queryClient]);
  return result ? <ClientStopResult result={result.operation} home={result.home} /> : <ClientConsole />;
}

function ClientConsole() {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [policyTarget] = useState(policyEmbedTarget);
  const [context, setContext] = useState<WebRuntimeContext | null>(null);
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
        if (!background && !policyTarget && next.mode === "local-admin" &&
            (isEmbeddedServerView(window.location.search) || next.workspaceRole === "tenant") &&
            next.runtime?.language) {
          const language = normalizeLanguage(next.runtime.language);
          if (i18n.language !== language) void i18n.changeLanguage(language);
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
      if (!background && current === generation.current)
        setError(cause instanceof Error ? cause.message : String(cause));
      throw cause;
    }
  }, [policyTarget, queryClient]);

  const refreshContext = useCallback((background = false) => {
    if (!background) {
      backgroundRefresh.current = null;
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
  }, [queryClient, refreshContext]);
  useEffect(() => {
    if (context?.mode !== "local-admin") return;
    const refresh = () => {
      if (!context.marketListed && document.visibilityState === "hidden") return;
      void refreshContext(true).catch(() => {});
    };
    const timer = window.setInterval(refresh, context.marketListed ? 25_000 : 60_000);
    window.addEventListener("focus", refresh);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", refresh);
    };
  }, [context?.mode, context?.marketListed, refreshContext]);
  const tenant = context?.workspaceRole === "tenant";
  const signOut = useCallback(() => {
    if (tenant) {
      clearEmbeddedSession();
      window.dispatchEvent(new CustomEvent(SERVER_AUTH_EXPIRED_EVENT));
      return;
    }
    writeToken(null);
    if (isRemoteWebMode()) clearRouterSessionTokens();
    void refreshContext().catch(() => {});
  }, [refreshContext, tenant]);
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
      canManageProcess: context?.canManageProcess === true && (!isRemoteWebMode() || !usingApiToken()),
      routerHome: routerHome(context?.router),
      marketListed: context?.marketListed,
      configDir: context?.runtime?.configDir,
      passwordConfigured: context?.auth?.methods?.includes("password"),
    };
  }, [context]);
  useEffect(() => {
    if (!error && !policyTarget && context?.mode === "local-admin" &&
        context.workspaceRole === "tenant" && context.leaseId && context.status !== "workspace_leased")
      reportTenantReady(context.leaseId);
  }, [context, error, policyTarget]);
  if (policyTarget) {
    if (!context && !error) return null;
    return <WorkspaceScope.Provider value={scope}>
      <EmbeddedModelPolicy key={workspaceEpoch} target={policyTarget}
        authorized={!error && context?.mode === "local-admin" && context.status !== "workspace_leased"} />
    </WorkspaceScope.Provider>;
  }
  if (error)
    return (
      <EmptyState title={t("common.error")} value={error}>
        <Button onClick={() => void refreshContext().catch(() => {})}>{t("lease.retry")}</Button>
      </EmptyState>
    );
  if (!context) return <EmptyState title={t("common.loading")} value={t("server.common.runtime")} />;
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
      <ClientWebLoginPage onAuthenticated={refreshContext} />
    ) : (
      <LoginPanel context={context} onAuthenticated={refreshContext} />
    );
  }
  return (
    <WorkspaceScope.Provider value={scope}>
      {!tenant && <PasswordPrompt />}
      {/* A new lease remounts the console so no state leaks between tenants. */}
      <ServerApp
        key={workspaceEpoch}
        onSignOut={signOut}
        enableWebTerminal={!tenant && context.runtime?.enableWebTerminal !== false}
      />
    </WorkspaceScope.Provider>
  );
}
function EmptyState({
  title,
  value,
  children,
}: {
  title: string;
  value: string;
  children?: React.ReactNode;
}) {
  return (
    <main className="panel">
      <div className="empty-state">
        <Network size={24} />
        <h1 className="font-semibold">{title}</h1>
        <span>{value}</span>
        {children}
      </div>
    </main>
  );
}
