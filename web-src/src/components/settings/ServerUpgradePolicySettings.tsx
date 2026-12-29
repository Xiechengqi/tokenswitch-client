import { useQuery } from "@tanstack/react-query";
import { Loader2, Shield } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import {
  DEFAULT_UPGRADE_POLICY,
  useSaveUpgradePolicyMutation,
  useUpgradePolicyQuery,
} from "@/lib/query/upgradePolicy";
import {
  useMarketWorkspaceQuery,
  useSaveTenantUpgradePolicyMutation,
} from "@/lib/query/marketWorkspace";
import { useIsTenant } from "@/lib/workspaceScope";
import { useHostLock } from "@/components/settings/HostLocked";
import { loadAdminRuntimeVersionInfo } from "@/lib/server-legacy-api";
import type { UpgradePolicy } from "@/types";

/**
 * The owner edits the installation policy; a tenant edits the lease's policy
 * through `/web-api/market/upgrade-policy`. Router-owner delegation stays with
 * the host, so a tenant sees that switch locked.
 */
export function ServerUpgradePolicySettings() {
  const { t } = useTranslation();
  const tenant = useIsTenant();
  const owner = useUpgradePolicyQuery();
  const ownerSave = useSaveUpgradePolicyMutation();
  const workspace = useMarketWorkspaceQuery(tenant);
  const tenantSave = useSaveTenantUpgradePolicyMutation();
  const delegateLock = useHostLock(tenant);
  const policy: UpgradePolicy = tenant
    ? {
        delegateUpgradeToRouterOwner: false,
        autoUpgradeEnabled:
          workspace.data?.autoUpgradeEnabled ??
          DEFAULT_UPGRADE_POLICY.autoUpgradeEnabled,
        autoUpgradeCheckIntervalMinutes:
          workspace.data?.autoUpgradeCheckIntervalMinutes ??
          DEFAULT_UPGRADE_POLICY.autoUpgradeCheckIntervalMinutes,
      }
    : owner.policy;
  // The version card seeds this query. Refresh locally while the policy is on.
  const version = useQuery({
    queryKey: ["adminVersion"],
    queryFn: ({ signal }) => loadAdminRuntimeVersionInfo(signal),
    enabled: (query) => policy.autoUpgradeEnabled && !!query.state.data,
    refetchInterval: (query) =>
      query.state.data?.autoUpgrade?.status === "waiting" ? 5_000 : 30_000,
    retry: false,
  });
  const status = policy.autoUpgradeEnabled && !version.isError
    ? version.data?.autoUpgrade
    : undefined;
  const count = version.data?.activeRequests;
  const commit = status?.commitId.slice(0, 7);
  let summary = "";
  if (status?.status === "waiting" && count != null) {
    const date = new Date(status.deadline);
    const pad = (n: number) => String(n).padStart(2, "0");
    const deadline = `${pad(date.getMonth() + 1)}/${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
    summary = count > 0
      ? t("settings.upgradePolicy.waiting", { commit, count, deadline })
      : t("settings.upgradePolicy.restarting", { commit, deadline });
  } else if (status?.status === "skipped") {
    summary = status.reason === "failed"
      ? t("settings.upgradePolicy.failed", { commit })
      : t("settings.upgradePolicy.rolledBack", { commit });
  }
  const isLoading = tenant ? workspace.isPending : owner.isLoading;
  const saveMutation = tenant ? tenantSave : ownerSave;
  const busy = saveMutation.isPending;
  const controlsDisabled = busy || isLoading;
  const [intervalDraft, setIntervalDraft] = useState(
    policy.autoUpgradeCheckIntervalMinutes,
  );

  useEffect(() => {
    setIntervalDraft(policy.autoUpgradeCheckIntervalMinutes);
  }, [policy.autoUpgradeCheckIntervalMinutes]);

  async function updatePolicy(patch: Partial<UpgradePolicy>) {
    const next = { ...policy, ...patch };
    try {
      await saveMutation.mutateAsync(next);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    }
  }

  return (
    <Accordion type="multiple" defaultValue={[]} className="w-full">
      <AccordionItem
        value="upgradePolicy"
        className="rounded-xl glass-card overflow-hidden"
      >
        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <Shield className="h-5 w-5 shrink-0 text-violet-500" />
            <div className="min-w-0 space-y-1 text-left">
              <h3 className="text-sm font-medium leading-none">
                {t("settings.upgradePolicy.title", {
                  defaultValue: "升级策略",
                })}
              </h3>
              <p className="whitespace-normal [overflow-wrap:anywhere] text-xs font-normal text-muted-foreground">
                {summary || t("settings.upgradePolicy.description")}
              </p>
            </div>
          </div>
        </AccordionTrigger>
        <AccordionContent className="px-6 pb-6 pt-4 border-t border-border/50">
          {isLoading ? (
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" />
              {t("common.loading", { defaultValue: "加载中" })}
            </div>
          ) : null}
          <div className="space-y-6">
            <div className="flex items-center justify-between gap-4">
              <div className="space-y-1">
                <Label>
                  {t("settings.upgradePolicy.delegateTitle", {
                    defaultValue: "授权 Router Owner 代升级",
                  })}
                </Label>
                <p className="text-xs text-muted-foreground">
                  {t("settings.upgradePolicy.delegateDescription", {
                    defaultValue:
                      "开启后，Router Web 中 Router owner 可对这台 server 执行强制升级。",
                  })}
                </p>
                {delegateLock.hint}
              </div>
              <Switch
                checked={policy.delegateUpgradeToRouterOwner}
                disabled={controlsDisabled || delegateLock.locked}
                {...delegateLock.lockProps}
                onCheckedChange={(checked) =>
                  void updatePolicy({ delegateUpgradeToRouterOwner: checked })
                }
              />
            </div>

            <div className="flex items-center justify-between gap-4">
              <div className="space-y-1">
                <Label>
                  {t("settings.upgradePolicy.autoUpgradeTitle", {
                    defaultValue: "自动升级",
                  })}
                </Label>
                <p className="text-xs text-muted-foreground">
                  {t("settings.upgradePolicy.autoUpgradeDescription", {
                    defaultValue:
                      "有新版时先下载，等没有请求时再重启，最多等 6 小时。",
                  })}
                </p>
              </div>
              <Switch
                checked={policy.autoUpgradeEnabled}
                disabled={controlsDisabled}
                onCheckedChange={(checked) =>
                  void updatePolicy({ autoUpgradeEnabled: checked })
                }
              />
            </div>

            <div className="flex items-center justify-between gap-4">
              <div className="space-y-1">
                <Label>
                  {t("settings.upgradePolicy.intervalTitle", {
                    defaultValue: "自动检查间隔（分钟）",
                  })}
                </Label>
                <p className="text-xs text-muted-foreground">
                  {t("settings.upgradePolicy.intervalDescription", {
                    defaultValue: "默认 60 分钟，最小 5 分钟。",
                  })}
                </p>
              </div>
              <Input
                type="number"
                min={5}
                max={1440}
                className="w-28"
                disabled={controlsDisabled || !policy.autoUpgradeEnabled}
                value={intervalDraft}
                onChange={(event) => {
                  const value = Number.parseInt(event.target.value, 10);
                  if (!Number.isFinite(value)) return;
                  setIntervalDraft(value);
                }}
                onBlur={() => {
                  const minutes = Math.min(
                    1440,
                    Math.max(5, intervalDraft || 60),
                  );
                  setIntervalDraft(minutes);
                  if (minutes !== policy.autoUpgradeCheckIntervalMinutes) {
                    void updatePolicy({
                      autoUpgradeCheckIntervalMinutes: minutes,
                    });
                  }
                }}
              />
            </div>
          </div>
        </AccordionContent>
      </AccordionItem>
    </Accordion>
  );
}
