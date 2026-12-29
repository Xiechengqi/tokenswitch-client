import { useTranslation } from "react-i18next";
import { BuddyCheckinControl, BuddyCheckinNotice } from "@/components/providers/forms/BuddyCheckinControl";
import type { ManagedAuthAccount } from "@/lib/api/auth";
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
