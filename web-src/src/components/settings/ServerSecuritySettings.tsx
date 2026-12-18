import { ShieldCheck } from "lucide-react";
import { useTranslation } from "react-i18next";

/**
 * Owner stand-in for the old password card. Clients have no local password:
 * the owner signs in on the Router, so there is nothing to set here. Both
 * owners and tenants sign out from the shared Settings footer.
 */
export function ServerSecuritySettings() {
  const { t } = useTranslation();
  return (
    <section className="space-y-4">
      <div className="flex items-center gap-3 rounded-xl border border-border bg-card/50 p-4">
        <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
          <ShieldCheck className="h-4 w-4 text-emerald-500" aria-hidden="true" />
        </div>
        <div className="min-w-0 space-y-1">
          <p className="text-sm font-medium leading-none">
            {t("settings.serverSecurity.routerSignInTitle")}
          </p>
          <p className="text-xs text-muted-foreground">
            {t("settings.serverSecurity.routerSignInDescription")}
          </p>
        </div>
      </div>
    </section>
  );
}
