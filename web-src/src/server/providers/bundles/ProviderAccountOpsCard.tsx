import type { ReactNode } from "react";
import { Wrench } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { ConfigCard } from "./ConfigCard";

export function ProviderAccountOpsCard({
  summary, accountLabel, wrapSummary, children,
}: {
  summary: string;
  accountLabel?: string;
  wrapSummary?: boolean;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const panel = useProviderPanel("accountOps");
  return (
    <ConfigCard
      id="bundle-card-account-ops"
      title={t("providerBundle.cardAccountOps")}
      icon={<Wrench className="h-4 w-4 text-muted-foreground" />}
      summary={summary}
      wrapSummary={wrapSummary}
      open={panel.open}
      onOpenChange={panel.setOpen}
    >
      <div className="space-y-6">
        {accountLabel && (
          <p className="text-sm text-muted-foreground break-all">
            {t("providerEdit.opsTarget", { account: accountLabel })}
          </p>
        )}
        {children}
      </div>
    </ConfigCard>
  );
}
