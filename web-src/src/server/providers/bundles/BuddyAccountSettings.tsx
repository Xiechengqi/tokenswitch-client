import { CalendarCheck } from "lucide-react";
import { useTranslation } from "react-i18next";
import { DeviceCodeManagedAccountSection } from "@/components/providers/forms/KimiOAuthSection";
import { WorkBuddyCheckinControl } from "@/components/providers/forms/WorkBuddyCheckinControl";
import { Button } from "@/components/ui/button";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView } from "@/lib/api/providers";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { savedBuddyAccount } from "./bundleCard";
import type { ProviderBundleEditorDraft } from "./bundleDraft";

export function BuddyAccountSettings({
  draft, saved, account, loading, failed, reload, catalogError,
}: {
  draft: ProviderBundleEditorDraft;
  saved?: ProviderBundleView;
  account?: ManagedAuthAccount;
  loading: boolean;
  failed: boolean;
  reload: () => void;
  catalogError?: unknown;
}) {
  const { t } = useTranslation();
  const workBuddy = draft.familyId === "family.workbuddy_oauth";
  if (!workBuddy && draft.familyId !== "family.codebuddy_oauth") return null;

  const bound = saved?.id === draft.id && !failed && account &&
    draft.accountId === account.id && draft.accountGeneration === account.authIdentityGeneration
    ? savedBuddyAccount(saved, [account]) : undefined;
  const site = bound?.buddy?.site;
  const repair = bound && (bound.requiresReauthorization || requiresProviderReauthorization(catalogError));
  const notice = failed ? "loadError" : loading ? "loading"
    : draft.accountId && !account ? "bindingUnavailable" : "saveBinding";
  return <>
    {repair && bound && (
      <section className="space-y-2 rounded-lg border border-amber-500/50 bg-amber-500/5 p-4">
        <h3 className="text-sm font-semibold">{t("buddyAuth.required")}</h3>
        <p className="text-sm">{t("buddyAuth.repairHint", {
          account: managedAuthAccountLabel(bound),
          site: t(`workBuddyOauth.${site === "cn" || site === "intl" ? site + "Site" : "unknownSite"}`),
        })}</p>
        {bound.reauthorizationSinceMs && <p className="text-xs text-muted-foreground">
          {t(bound.reauthorizationReason === "invalid_grant" ? "buddyAuth.revokedAt" : "buddyAuth.failedAt",
            { time: new Date(bound.reauthorizationSinceMs).toLocaleString() })}
        </p>}
        {(site === "cn" || site === "intl") && (
          <DeviceCodeManagedAccountSection
            key={JSON.stringify([bound.provider, bound.id, bound.authIdentityGeneration, site])}
            authProvider={bound.provider}
            authStatusLabel={t("buddyAuth.required")}
            loginLabel={t("buddyAuth.reauthorize")}
            reauthorizationOnly
            loginOptions={{ codeBuddySite: site, accountId: bound.id, authIdentityGeneration: bound.authIdentityGeneration }}
          />
        )}
      </section>
    )}
    {workBuddy && (
      <section id="bundle-card-workbuddy-checkin" aria-labelledby="buddy-checkin-title" className="space-y-3 rounded-lg border bg-card p-4">
        <h3 id="buddy-checkin-title" className="flex items-center gap-2 text-sm font-semibold">
          <CalendarCheck className="h-4 w-4 text-muted-foreground" />
          {t("workBuddyCheckin.title")}
        </h3>
        {bound ? (
          <WorkBuddyCheckinControl key={JSON.stringify([bound.id, bound.authIdentityGeneration])}
            account={bound} editable />
        ) : (
          <p className="text-xs text-muted-foreground" role="status">
            {t(`workBuddyCheckin.${notice}`)}
            {failed && <Button type="button" size="sm" variant="ghost" onClick={reload}>
              {t("workBuddyCheckin.reload")}
            </Button>}
          </p>
        )}
      </section>
    )}
  </>;
}
