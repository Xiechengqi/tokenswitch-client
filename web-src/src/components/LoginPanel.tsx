import { errorDetail } from "@/utils/errorUtils";
import i18n from "@/i18n";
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
  return errorDetail(error).toLowerCase().includes("already complete");
}

function formatSetupError(error: unknown): string {
  const message = errorMessage(error);
  if (errorDetail(error).includes("client_tunnel_subdomain_conflict")) {
    return i18n.t("operationError.taken");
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

function RecoveryCommand({ command, label }: { command: string; label: string }) {
  return (
    <div className="flex min-w-0 items-center gap-2 rounded-md border bg-muted/50 p-2 text-foreground">
      <code className="min-w-0 flex-1 select-all" dir="ltr">{command}</code>
      <CopyValue value={command} label={label} />
    </div>
  );
}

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
  const email = ownerEmail.trim();
  const validEmail = /^[^\s@.]+(?:\.[^\s@.]+)*@[^\s@.]+(?:\.[^\s@.]+)+$/.test(email);
  const invalidEmail = email.length > 0 && !validEmail;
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
    if (!validEmail) return;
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
        ownerEmail: email,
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
                    <RecoveryCommand command="tokenswitch-client resume" label={t("server.auth.copyResume")} />
                  </>
                ) : connection.status === "failed"
                  ? t("server.auth.connectionFailed")
                  : t("server.auth.connecting")}
              </div>
            )}
            {context.auth?.maskedOwnerEmail && (
              <div className="min-w-0 space-y-2 text-sm text-muted-foreground">
                <p>{t("server.auth.pendingOwner", { email: context.auth.maskedOwnerEmail })}</p>
                <RecoveryCommand command="tokenswitch-client owner-email" label={t("server.auth.copyOwnerCommand")} />
              </div>
            )}
          </section>
        </div>
      </div>
    );
  }

  return (
    <div className="auth-shell">
      <div className="auth-shell-card min-w-0">
        <AuthLanguageSwitcher />
        <form className="auth-panel grid-cols-1 [overflow-wrap:anywhere]" onSubmit={(event) => void submitSetup(event)}>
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
                  {t("server.auth.setupTitle", { defaultValue: "初始化 Client" })}
                </span>
              </div>
            </div>
            <p className="auth-panel-subtitle">
              {t("server.auth.setupSubtitle", {
                defaultValue: "填写自己的邮箱，选择 Router 和 Client 子域名。安装后请打开 Client 地址登录。",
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
                  inputMode="email"
                  autoCapitalize="none"
                  disabled={busy !== null}
                  aria-invalid={invalidEmail}
                  aria-describedby={invalidEmail ? "setup-email-error" : undefined}
                />
                {invalidEmail && (
                  <span id="setup-email-error" role="alert" className="text-xs text-red-700 dark:text-red-400">
                    {t("server.auth.invalidOwnerEmail")}
                  </span>
                )}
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
              <div className="col-span-full grid min-w-0 gap-1.5">
                <label className="field-label-row" htmlFor="setup-client-subdomain">
                  <span>{t("server.auth.clientSubdomain")}</span>
                  <span className="field-label-hint">
                    {t("server.auth.clientSubdomainAuto")}
                  </span>
                </label>
                <div className="subdomain-field">
                  <input
                    id="setup-client-subdomain"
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
              </div>
            </div>
          ) : null}

          {error ? <div className="form-error">{error}</div> : null}

          {validEmail && (
            <p className="min-w-0 text-sm text-foreground" aria-live="polite">
              {t("server.auth.setupDestination", { email })}
            </p>
          )}
          <div className="auth-panel-footer">
            <button
              className="primary-button"
              type="submit"
              disabled={busy !== null || !validEmail || !routerDomain.trim()}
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
