import { FormEvent, useEffect, useState } from "react";
import { Copy, KeyRound, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import { Button } from "@/components/ui/button";
import { copyText } from "@/lib/clipboard";
import { toast } from "sonner";
import { AuthLanguageSwitcher } from "@/components/AuthLanguageSwitcher";
import { ShareRouterSelector } from "@/components/share/ShareRouterSelector";
import { SubdomainGeneratorButton } from "@/components/SubdomainGeneratorButton";
import {
  checkSetupRouter,
  checkSetupSubdomain,
  completeServerSetup,
  suggestSetupSubdomain,
} from "@/lib/server-legacy-api";
import { DEFAULT_SHARE_ROUTER_DOMAIN } from "@/config/shareRegions";
import { WebRuntimeContext } from "@/lib/runtime";
import {
  normalizeShareRouterDomain,
  shareRouterUrlFromDomain,
} from "@/utils/shareRouter";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isSetupAlreadyCompleteError(error: unknown): boolean {
  return errorMessage(error).toLowerCase().includes("already complete");
}

function formatSetupError(error: unknown): string {
  const message = errorMessage(error);
  if (message.includes("client_tunnel_subdomain_conflict")) {
    return "该 Client 子域名已被其他安装占用，请更换或使用随机生成。";
  }
  return message;
}

async function saveSetupConfig(input: {
  ownerEmail: string;
  routerDomain: string;
  clientTunnelSubdomain?: string;
}): Promise<void> {
  try {
    await completeServerSetup({
      password: "",
      ownerEmail: input.ownerEmail,
      routerUrl: shareRouterUrlFromDomain(input.routerDomain),
      clientTunnelSubdomain: input.clientTunnelSubdomain,
    });
  } catch (error) {
    if (!isSetupAlreadyCompleteError(error)) throw error;
  }
}

function CopyValue({ value, label }: { value: string; label: string }) {
  const { t } = useTranslation();
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      className="min-h-8 shrink-0"
      aria-label={label}
      title={label}
      onClick={() => void copyText(value)
        .then(() => toast.success(t("common.copied")))
        .catch(() => toast.error(t("common.error")))}
    >
      <Copy className="size-4" aria-hidden="true" />
    </Button>
  );
}

const resumeCommand = "tokenswitch-client resume";

export function LoginPanel({
  context,
  onAuthenticated,
}: {
  context: WebRuntimeContext;
  onAuthenticated: () => Promise<WebRuntimeContext>;
}) {
  const { t } = useTranslation();
  const setupRequired =
    context.status === "setup-required" || context.auth?.setupRequired;
  const [ownerEmail, setOwnerEmail] = useState(context.auth?.ownerEmail ?? "");
  const [routerDomain, setRouterDomain] = useState(DEFAULT_SHARE_ROUTER_DOMAIN);
  const [routerDomainError, setRouterDomainError] = useState<string | null>(null);
  const [clientTunnelSubdomain, setClientTunnelSubdomain] = useState("");
  const [subdomainStatus, setSubdomainStatus] = useState<
    "idle" | "checking" | "available" | "unavailable"
  >("idle");
  const [subdomainHint, setSubdomainHint] = useState<string | null>(null);
  const [routerReachable, setRouterReachable] = useState<boolean | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!setupRequired) return;
    const trimmed = clientTunnelSubdomain.trim();
    if (!trimmed) {
      setSubdomainStatus("idle");
      setSubdomainHint(null);
      return;
    }
    let active = true;
    setSubdomainStatus("checking");
    setSubdomainHint(null);
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const normalizedRouterDomain = normalizeShareRouterDomain(routerDomain);
          const response = await checkSetupSubdomain({
            routerUrl: shareRouterUrlFromDomain(normalizedRouterDomain),
            subdomain: trimmed,
          });
          if (!active) return;
          if (!response.checked) {
            setSubdomainStatus("idle");
            setSubdomainHint(t("server.auth.subdomainUnchecked"));
          } else if (response.available) {
            setSubdomainStatus("available");
            setSubdomainHint(t("server.auth.clientSubdomainAvailable"));
          } else {
            setSubdomainStatus("unavailable");
            setSubdomainHint(t("server.auth.clientSubdomainTaken"));
          }
        } catch (reason) {
          if (!active) return;
          setSubdomainStatus("idle");
          setSubdomainHint(formatSetupError(reason));
        }
      })();
    }, 400);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [clientTunnelSubdomain, routerDomain, setupRequired, t]);

  useEffect(() => {
    if (!setupRequired) return;
    let active = true;
    setRouterReachable(null);
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          const normalizedRouterDomain = normalizeShareRouterDomain(routerDomain);
          const response = await checkSetupRouter({
            routerUrl: shareRouterUrlFromDomain(normalizedRouterDomain),
          });
          if (!active) return;
          setRouterReachable(response.reachable);
        } catch {
          if (!active) return;
          setRouterReachable(false);
        }
      })();
    }, 400);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [routerDomain, setupRequired]);

  useEffect(() => {
    if (context.auth?.ownerEmail) {
      setOwnerEmail(context.auth.ownerEmail);
    }
  }, [context.auth?.ownerEmail]);

  async function submitSetup(event?: FormEvent) {
    event?.preventDefault();
    setError(null);
    setRouterDomainError(null);
    if (subdomainStatus === "unavailable") {
      setError(t("server.auth.clientSubdomainTaken"));
      return;
    }
    setBusy("setup");
    try {
      let normalizedRouterDomain: string;
      try {
        normalizedRouterDomain = normalizeShareRouterDomain(routerDomain);
      } catch (reason) {
        const key = errorMessage(reason);
        setRouterDomainError(t(key, { defaultValue: "Router 域名无效" }));
        return;
      }
      await saveSetupConfig({
        ownerEmail,
        routerDomain: normalizedRouterDomain,
        clientTunnelSubdomain: clientTunnelSubdomain.trim() || undefined,
      });
      await onAuthenticated();
    } catch (reason) {
      setError(formatSetupError(reason));
    } finally {
      setBusy(null);
    }
  }

  if (!setupRequired) {
    const connection = context.auth?.publicConnection;
    return (
      <div className="auth-shell">
        <div className="auth-shell-card auth-local min-w-0">
          <AuthLanguageSwitcher />
          <section className="auth-panel grid-cols-1 [overflow-wrap:anywhere]">
            <div className="auth-panel-brand">
              <img src="./favicon.png" alt="" className="auth-panel-logo" width={40} height={40} />
              <strong>{t("server.auth.localPasswordOff")}</strong>
            </div>
            <p className="auth-panel-subtitle">{t("server.auth.openRouterConsole")}</p>
            {connection && (
              <div className="flex min-w-0 items-center gap-2 rounded-md border bg-muted/50 p-2">
                <a className="min-w-0 flex-1 text-sm underline underline-offset-4" href={connection.url} rel="noreferrer">
                  {connection.url}
                </a>
                <CopyValue value={connection.url} label={t("server.auth.copyAddress")} />
              </div>
            )}
            {connection && connection.status !== "connected" && (
              <div role="status" className="min-w-0 space-y-2 text-sm text-muted-foreground">
                {connection.status === "stopped" ? (
                  <>
                    <p>{t("server.auth.connectionStopped")}</p>
                    <div className="flex min-w-0 items-center gap-2 rounded-md border bg-muted/50 p-2 text-foreground">
                      <code className="min-w-0 flex-1 select-all" dir="ltr">{resumeCommand}</code>
                      <CopyValue value={resumeCommand} label={t("server.auth.copyResume")} />
                    </div>
                  </>
                ) : connection.status === "failed"
                  ? t("server.auth.connectionFailed")
                  : t("server.auth.connecting")}
              </div>
            )}
          </section>
        </div>
      </div>
    );
  }

  return (
    <div className="auth-shell">
      <div className="auth-shell-card">
        <AuthLanguageSwitcher />
        <form className="auth-panel" onSubmit={(event) => void submitSetup(event)}>
          <div className="auth-panel-header">
            <div className="auth-panel-brand">
              <img
                src="./favicon.png"
                alt=""
                className="auth-panel-logo"
                width={40}
                height={40}
              />
              <div>
                <strong>{t("server.common.server")}</strong>
                <span>
                  {t("server.auth.setupTitle", { defaultValue: "初始化 Server" })}
                </span>
              </div>
            </div>
            <p className="auth-panel-subtitle">
              {t("server.auth.setupSubtitle", {
                defaultValue: "设置 Owner 邮箱、Router 和 Client 子域名，启动后验证邮箱。",
              })}
            </p>
          </div>

          {setupRequired ? (
            <div className="auth-grid">
              <label>
                <span>{t("server.auth.ownerEmail")}</span>
                <input
                  value={ownerEmail}
                  onChange={(event) => setOwnerEmail(event.target.value)}
                  autoComplete="email"
                />
              </label>
              <label>
                <span>
                  {t("share.tunnel.region", { defaultValue: "路由节点" })}
                </span>
                <ShareRouterSelector
                  value={routerDomain}
                  onChange={(value) => {
                    setRouterDomain(value);
                    setRouterDomainError(null);
                  }}
                  selectId="setup-share-router"
                  customInputId="setup-share-router-custom"
                  disabled={busy !== null}
                  error={routerDomainError}
                />
              </label>
              <label>
                <div className="field-label-row">
                  <span>{t("server.auth.clientSubdomain")}</span>
                  <span className="field-label-hint">
                    {t("server.auth.clientSubdomainAuto")}
                  </span>
                </div>
                <div className="subdomain-field">
                  <input
                    className="subdomain-field-input"
                    value={clientTunnelSubdomain}
                    autoComplete="off"
                    disabled={busy !== null}
                    onChange={(event) =>
                      setClientTunnelSubdomain(event.target.value)
                    }
                  />
                  <SubdomainGeneratorButton
                    disabled={
                      busy !== null ||
                      routerReachable !== true ||
                      !routerDomain.trim()
                    }
                    onGenerated={setClientTunnelSubdomain}
                    onError={setError}
                    suggest={async () => {
                      const normalizedRouterDomain =
                        normalizeShareRouterDomain(routerDomain);
                      return suggestSetupSubdomain({
                        routerUrl: shareRouterUrlFromDomain(
                          normalizedRouterDomain,
                        ),
                      });
                    }}
                  />
                </div>
                {routerReachable === false ? (
                  <span className="text-xs text-muted-foreground">
                    {t("server.auth.routerUnreachableForSubdomain")}
                  </span>
                ) : null}
                {subdomainHint ? (
                  <span
                    className={
                      subdomainStatus === "unavailable"
                        ? "text-xs text-red-700 dark:text-red-400"
                        : "text-xs text-muted-foreground"
                    }
                  >
                    {subdomainHint}
                  </span>
                ) : null}
              </label>
            </div>
          ) : null}

          {error ? <div className="form-error">{error}</div> : null}

          <div className="auth-panel-footer">
            <button
              className="primary-button"
              type="submit"
              disabled={busy !== null || !ownerEmail.trim() || !routerDomain.trim()}
            >
              {busy === "setup" ? (
                <Loader2 size={16} className="spin" />
              ) : (
                <KeyRound size={16} />
              )}
              <span>{t("server.common.setup")}</span>
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
