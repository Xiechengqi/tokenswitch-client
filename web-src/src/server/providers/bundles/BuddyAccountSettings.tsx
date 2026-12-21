import { useTranslation } from "react-i18next";
import { DeviceCodeManagedAccountSection } from "@/components/providers/forms/KimiOAuthSection";
import { BuddyCheckinControl, BuddyCheckinNotice } from "@/components/providers/forms/BuddyCheckinControl";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { ProviderAccountOpsCard } from "./ProviderAccountOpsCard";
import { CodeBuddyCheckinGuide } from "./CodeBuddyCheckinGuide";

export function CodeBuddyAccountOps({ bound, catalogError }: {
  bound: ManagedAuthAccount;
  catalogError?: unknown;
}) {
  const { t } = useTranslation();
  // Older servers only advertise the desktop guide and cached credits.
  if (!bound.buddy?.checkinSupported) {
    return (
      <ProviderAccountOpsCard summary={t("intlCheckin.title")} wrapSummary>
        <CodeBuddyCheckinGuide account={bound} catalogError={catalogError} />
      </ProviderAccountOpsCard>
    );
  }
  return (
    <BuddyCheckinControl account={bound} editable reauthorize={requiresProviderReauthorization(catalogError)}>
      <CodeBuddyCheckinGuide account={bound} catalogError={catalogError} embedded />
    </BuddyCheckinControl>
  );
}

export function WorkBuddyAccountOps({
  bound, loading, bindingUnavailable, reload,
}: {
  bound?: ManagedAuthAccount;
  loading: boolean;
  bindingUnavailable: boolean;
  reload?: () => void;
}) {
  const { t } = useTranslation();
  if (!bound) {
    const notice = reload ? "loadError" : loading ? "loading"
      : bindingUnavailable ? "bindingUnavailable" : "saveBinding";
    const message = t(`workBuddyCheckin.${notice}`);
    return (
      <ProviderAccountOpsCard summary={message} wrapSummary>
        <BuddyCheckinNotice message={message} reload={reload} />
      </ProviderAccountOpsCard>
    );
  }
  return (
    <BuddyCheckinControl
      key={JSON.stringify([bound.id, bound.authIdentityGeneration])}
      account={bound}
      editable
    />
  );
}

export function BuddyReauthorization({
  bound, catalogError,
}: {
  bound: ManagedAuthAccount;
  catalogError?: unknown;
}) {
  const { t } = useTranslation();
  if (!bound.requiresReauthorization && !requiresProviderReauthorization(catalogError)) return null;
  const site = bound.buddy?.site;
  return (
    <section id="bundle-card-repair" className="space-y-2 rounded-lg border border-amber-500/50 bg-amber-500/5 p-4">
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
  );
}
