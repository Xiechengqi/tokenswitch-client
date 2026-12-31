import { ShieldCheck } from "lucide-react";
import { useTranslation } from "react-i18next";

import { formatLeaseRemaining, useLeaseRemaining } from "@/hooks/useLeaseCountdown";
import { useWorkspaceScope } from "@/lib/workspaceScope";

/**
 * Tenant stand-in for the owner's password card: a tenant signs in with the
 * Router account that rented the Client, so there is no password to change.
 * Leaving the workspace ends only this window's access.
 */
export function TenantSessionSettings() {
  const { t, i18n } = useTranslation();
  const { leaseExpiresAt, tenantEmail } = useWorkspaceScope();
  const remaining = useLeaseRemaining(leaseExpiresAt);

  return (
    <section className="space-y-4">
      <div className="flex flex-col gap-3 rounded-xl border border-border bg-card/50 p-4 transition-colors hover:bg-muted/50 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
        <div className="flex min-w-0 items-center gap-3">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
            <ShieldCheck className="h-4 w-4 text-amber-700 dark:text-amber-400" />
          </div>
          <div className="min-w-0 space-y-1">
            <p className="truncate text-sm font-medium leading-none">
              {tenantEmail || t("lease.sessionTitle")}
            </p>
            <p className="text-xs text-muted-foreground">
              {leaseExpiresAt && remaining != null ? (
                <time dateTime={new Date(leaseExpiresAt * 1000).toISOString()}>
                  {t("lease.expiresAt", {
                    date: new Date(leaseExpiresAt * 1000).toLocaleString(
                      i18n.language,
                    ),
                  })}
                  {" · "}
                  {formatLeaseRemaining(t, remaining)}
                </time>
              ) : (
                t("lease.sessionDescription")
              )}
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
