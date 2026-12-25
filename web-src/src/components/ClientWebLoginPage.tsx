import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { ExternalLink, LogIn } from "lucide-react";

import { AuthLanguageSwitcher } from "@/components/AuthLanguageSwitcher";
import { Button } from "@/components/ui/button";

/** The Router answers this root query with its Client sign-in page. */
export const ROUTER_SIGN_IN_PATH = "/?login=1";

/**
 * A Client never takes credentials on its own pages. Signing in happens on
 * the Router, which hands this Client a single-use ticket. This page only
 * sends the browser there. Keep explicit sign-out separate from an expired
 * session so single sign-on cannot immediately reopen the console.
 */
export function ClientWebLoginPage({ signedOut = false }: { signedOut?: boolean }) {
  const { t } = useTranslation();
  const embedded = window.top !== window;
  const returned = new URLSearchParams(window.location.search).get("login") === "1";
  const automatic = !signedOut && !embedded && !returned;

  useEffect(() => {
    if (automatic) window.location.replace(ROUTER_SIGN_IN_PATH);
  }, [automatic]);

  return (
    <div className="auth-shell">
      <div className="auth-shell-card">
        <AuthLanguageSwitcher />
        <section className="auth-panel" aria-live="polite">
          <div className="auth-panel-header">
            <div className="auth-panel-brand">
              <img src="./favicon.png" alt="" className="auth-panel-logo" width={40} height={40} />
              <strong>{t("server.auth.clientWeb.loginTitle")}</strong>
            </div>
            <p className="auth-panel-subtitle">
              {signedOut
                ? t("server.auth.clientWeb.signedOut")
                : embedded
                  ? t("server.auth.clientWeb.reopenTopLevel")
                  : returned
                    ? t("server.auth.clientWeb.routerUnavailable")
                    : t("server.auth.clientWeb.redirecting")}
            </p>
          </div>
          {embedded ? (
            <Button asChild variant="outline">
              <a href={ROUTER_SIGN_IN_PATH} target="_blank" rel="noopener noreferrer">
                <ExternalLink className="h-4 w-4" aria-hidden="true" />
                {t("server.auth.clientWeb.openInNewWindow")}
              </a>
            </Button>
          ) : !automatic ? (
            <Button
              variant="outline"
              onClick={() => window.location.replace(ROUTER_SIGN_IN_PATH)}
            >
              <LogIn className="h-4 w-4" aria-hidden="true" />
              {signedOut ? t("server.common.login") : t("server.auth.clientWeb.retry")}
            </Button>
          ) : null}
        </section>
      </div>
    </div>
  );
}
