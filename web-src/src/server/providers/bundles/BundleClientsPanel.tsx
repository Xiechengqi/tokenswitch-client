import { useState } from "react";
import { useTranslation } from "react-i18next";

import { ClientStatsTable } from "@/components/usage/ClientStatsTable";
import { Badge } from "@/components/ui/badge";
import {
  COMPATIBILITY_REVIEW_DAYS,
  agentClientLabel,
  compatibilityLimitation,
  isCompatibilityReviewDue,
  type ClientCompatibilityEntry,
} from "@/lib/agentClients";
import { getUsageRangePresetLabel } from "@/lib/usageRange";
import { cn } from "@/lib/utils";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { UsageRangePreset } from "@/types/usage";
import { APP_LABELS } from "./bundleApps";
import { bundleClientCompatibility } from "./bundleCard";

const OBSERVATION_PRESETS = ["7d", "30d"] as const satisfies readonly UsageRangePreset[];

/**
 * Agent clients for one Provider: the reviewed compatibility contract first,
 * then what clients actually sent through this Provider recently. The two
 * stay separate because observed success never promotes a contract entry.
 */
export function BundleClientsPanel({ bundle }: { bundle: ProviderBundleView }) {
  const { t, i18n } = useTranslation();
  const [preset, setPreset] = useState<(typeof OBSERVATION_PRESETS)[number]>("7d");
  const entries = bundleClientCompatibility(bundle);
  const language = i18n.resolvedLanguage || i18n.language || "en";
  const names = {
    unrecorded: t("usage.clientUnrecorded", "未记录"),
    other: t("usage.clientOther", "其他客户端"),
  };

  return (
    <div className="space-y-6">
      <section className="space-y-3">
        <div>
          <h3 className="text-sm font-semibold">
            {t("providerBundle.clientCompatibilityTitle", { defaultValue: "已验证客户端" })}
          </h3>
          <p className="mt-1 text-xs text-muted-foreground">
            {t("providerBundle.clientCompatibilityHint", {
              defaultValue: "经人工审核的兼容性记录，以具体客户端版本和证据为准；新版本需重新验证。",
            })}
          </p>
        </div>
        {entries.length === 0 ? (
          <p className="text-sm text-muted-foreground">
            {t("providerBundle.clientCompatibilityEmpty", { defaultValue: "此供应商类型尚无客户端兼容性记录。" })}
          </p>
        ) : (
          <ul className="divide-y rounded-md border">
            {entries.map((entry) => (
              <li key={`${entry.providerType}:${entry.surface}:${entry.client}:${entry.clientVersion}`} className="space-y-1 p-3">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-medium">
                    {agentClientLabel(entry.client, entry.clientVersion, names)}
                  </span>
                  <Badge variant="outline" className="h-5 px-1.5 text-[10px]">
                    {APP_LABELS[entry.surface as keyof typeof APP_LABELS] ?? entry.surface}
                  </Badge>
                  <Badge
                    variant="outline"
                    className={cn("h-5 px-1.5 text-[10px]", STATUS_CLASS[entry.status])}
                  >
                    {t(`providerBundle.clientStatus.${entry.status}`, { defaultValue: entry.status })}
                  </Badge>
                  <span className="text-xs text-muted-foreground">
                    {t(`providerBundle.clientVerification.${entry.verificationLevel}`, {
                      defaultValue: entry.verificationLevel,
                    })}
                    {entry.verifiedAt ? ` · ${entry.verifiedAt}` : ""}
                  </span>
                  {isCompatibilityReviewDue(entry) ? (
                    <Badge
                      variant="outline"
                      className="h-5 px-1.5 text-[10px] text-muted-foreground"
                      title={t("providerBundle.clientReviewDueHint", {
                        defaultValue: "验证已超过 {{days}} 天，客户端可能已有新版本，建议按维护流程重新验证。",
                        days: COMPATIBILITY_REVIEW_DAYS,
                      })}
                    >
                      {t("providerBundle.clientReviewDue", { defaultValue: "需复验" })}
                    </Badge>
                  ) : null}
                </div>
                <p className="text-xs text-muted-foreground">{compatibilityLimitation(entry, language)}</p>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="space-y-3 border-t pt-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h3 className="text-sm font-semibold">
              {t("providerBundle.clientObservationTitle", { defaultValue: "客户端观测" })}
            </h3>
            <p className="mt-1 text-xs text-muted-foreground">
              {t("providerBundle.clientObservationHint", {
                defaultValue: "按请求头自报的客户端统计经此供应商的请求，只用于发现问题，不代表兼容性结论。",
              })}
            </p>
          </div>
          <div className="flex h-8 items-center rounded-md border bg-background p-0.5">
            {OBSERVATION_PRESETS.map((value) => (
              <button
                key={value}
                type="button"
                onClick={() => setPreset(value)}
                className={cn(
                  "h-7 rounded px-2.5 text-xs",
                  preset === value ? "bg-muted text-foreground" : "text-muted-foreground hover:text-foreground",
                )}
              >
                {getUsageRangePresetLabel(value, t)}
              </button>
            ))}
          </div>
        </div>
        <ClientStatsTable
          range={{ preset }}
          filters={{ bundleId: bundle.id }}
          refreshIntervalMs={0}
          compact
        />
      </section>
    </div>
  );
}

const STATUS_CLASS: Record<ClientCompatibilityEntry["status"], string> = {
  supported: "border-emerald-500/40 text-emerald-700 dark:text-emerald-400",
  partial: "border-amber-500/40 text-amber-700 dark:text-amber-400",
  known_issue: "border-orange-500/40 text-orange-700 dark:text-orange-400",
  unsupported: "border-muted-foreground/40 text-muted-foreground",
};
