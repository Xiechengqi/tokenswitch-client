import { publicConnectionLabel } from "@/utils/publicConnection";
import { Button } from "@/components/ui/button";
import type { ReactNode } from "react";
import { Activity, Laptop } from "lucide-react";
import { motion } from "framer-motion";
import { useTranslation } from "react-i18next";
import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion";
import { ClientTunnelSettingsPanel } from "@/components/settings/ClientTunnelSettingsPanel";
import {
  formatShareHealthOverview,
  ShareHealthStatusPanel,
} from "@/components/settings/ShareHealthStatusPanel";
import { useClientTunnelQuery, useShareHealthQuery } from "@/lib/query";
import { HOST_LOCKED_KEY, HostLockedNotice } from "@/components/settings/HostLocked";
import { useIsTenant } from "@/lib/workspaceScope";

interface ShareSettingsTabProps {
  troubleCount?: number;
  onViewTrouble?: () => void;
}

interface ShareSettingsAccordionItemProps {
  value: string;
  icon: ReactNode;
  title: string;
  description: string;
  children: ReactNode;
}

function ShareSettingsAccordionItem({
  value,
  icon,
  title,
  description,
  children,
}: ShareSettingsAccordionItemProps) {
  return (
    <AccordionItem
      value={value}
      className="rounded-xl glass-card overflow-hidden"
    >
      <AccordionTrigger className="px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
            {icon}
          </div>
          <div className="min-w-0 space-y-1 text-left">
            <h3 className="text-sm font-medium leading-none">{title}</h3>
            <p className="text-xs font-normal text-muted-foreground [overflow-wrap:anywhere]">
              {description}
            </p>
          </div>
        </div>
      </AccordionTrigger>
      <AccordionContent className="border-t border-border/50 px-6 pb-6 pt-4">
        {children}
      </AccordionContent>
    </AccordionItem>
  );
}

export function ShareSettingsTab({ troubleCount = 0, onViewTrouble }: ShareSettingsTabProps) {
  const { t } = useTranslation();
  const tenant = useIsTenant();
  const { data: clientTunnel } = useClientTunnelQuery(!tenant);
  const health = useShareHealthQuery();
  const healthOverview = [
    formatShareHealthOverview(health.data, t),
    troubleCount > 0 && t("settings.share.health.serviceCount", { count: troubleCount }),
  ].filter(Boolean).join(" · ");

  const clientStatusLabel = publicConnectionLabel(clientTunnel?.status, t);

  return (
    <motion.div
      initial={{ opacity: 0, y: 10 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.3 }}
      className="space-y-4"
    >
      <Accordion type="multiple" defaultValue={[]} className="w-full space-y-4">
        <ShareSettingsAccordionItem
          value="client"
          icon={<Laptop className="h-5 w-5 text-sky-600 dark:text-sky-400" />}
          title={t("settings.share.sections.client.title", {
            defaultValue: "Client",
          })}
          description={
            tenant
              ? t(HOST_LOCKED_KEY)
              : t("settings.share.sections.client.description", {
                  status: clientStatusLabel,
                })
          }
        >
          {tenant ? (
            <HostLockedNotice />
          ) : (
            <ClientTunnelSettingsPanel />
          )}
        </ShareSettingsAccordionItem>

        <ShareSettingsAccordionItem
          value="health"
          icon={<Activity className="h-5 w-5 text-violet-500" />}
          title={t("settings.share.sections.health.title", {
            defaultValue: "连接状态",
          })}
          description={healthOverview}
        >
          <p className="mb-2 text-sm text-muted-foreground">{t("settings.share.health.scope")}</p>
          {troubleCount > 0 && (
            <div className="mb-3 flex items-center gap-2 text-sm text-destructive">
              {t("settings.share.health.serviceAlert", { count: troubleCount })}
              <Button type="button" size="sm" variant="outline" onClick={onViewTrouble}>
                {t("settings.share.health.view")}
              </Button>
            </div>
          )}
          <ShareHealthStatusPanel query={health} />
        </ShareSettingsAccordionItem>
      </Accordion>
    </motion.div>
  );
}
