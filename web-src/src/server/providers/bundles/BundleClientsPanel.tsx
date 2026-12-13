import { useState } from "react";
import { useTranslation } from "react-i18next";
import { AgentClientName } from "@/components/AgentClientName";
import { ClientStatsTable } from "@/components/usage/ClientStatsTable";
import {
  compatibilityLimitation,
  groupClientEvidence,
  isCompatibilityReviewDue,
  PROTOCOL_NAMES,
  type ClientCompatibilityEntry,
  type ClientCoverage,
} from "@/lib/agentClients";
import { getUsageRangePresetLabel } from "@/lib/usageRange";
import { cn } from "@/lib/utils";
import type { UsageRangePreset } from "@/types/usage";

const OBSERVATION_PRESETS = ["7d", "30d"] as const satisfies readonly UsageRangePreset[];

function reviewKey(entry: ClientCompatibilityEntry) {
  return [entry.client, entry.clientVersion, entry.protocol, entry.profileId, entry.site, entry.minClientVersion].join("/");
}

function Evidence({
  entry,
  protocols = [entry.protocol],
  conditional,
}: {
  entry: ClientCompatibilityEntry;
  protocols?: ClientCompatibilityEntry["protocol"][];
  conditional?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const language = i18n.resolvedLanguage || i18n.language || "en";
  const scope = [entry.site?.toUpperCase(), entry.minClientVersion && `Client ≥ ${entry.minClientVersion}`].filter(Boolean);
  return (
    <div className="space-y-1.5 text-xs text-muted-foreground">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <span className="font-medium text-foreground">
          <AgentClientName family={entry.client} /> {entry.clientVersion}
        </span>
        {protocols.map((protocol) => (
          <span key={protocol}>{PROTOCOL_NAMES[protocol]}</span>
        ))}
        {!!scope.length && (
          <span>
            {t("providerBundle.agents.conditional")} {scope.join(" · ")}
          </span>
        )}
        <span
          className={cn(
            "font-medium",
            conditional || entry.verificationLevel === "fixture_verified" ? "" : STATUS_CLASS[entry.status],
          )}
        >
          {conditional ? t("providerBundle.agents.pending") : t(`providerBundle.clientStatus.${entry.status}`)}
        </span>
        <span>{t(`providerBundle.clientVerification.${entry.verificationLevel}`)}</span>
        <time dateTime={entry.verifiedAt} className="tabular-nums">
          {entry.verifiedAt}
        </time>
        {isCompatibilityReviewDue(entry) && (
          <span className="text-amber-700 dark:text-amber-400">{t("providerBundle.clientReviewDue")}</span>
        )}
      </div>
      {!!entry.capabilities.length && (
        <p className="text-foreground">{entry.capabilities.map((key) => t(`providerBundle.agents.${key}`)).join(" · ")}</p>
      )}
      <p>{compatibilityLimitation(entry, language)}</p>
    </div>
  );
}

export function BundleClientsPanel({ coverage, bundleId }: { coverage: ClientCoverage[]; bundleId?: string }) {
  const { t } = useTranslation();
  const [preset, setPreset] = useState<(typeof OBSERVATION_PRESETS)[number]>("7d");
  return (
    <div className="space-y-5">
      <p className="text-xs text-muted-foreground">{t("providerBundle.clientCompatibilityHint")}</p>
      {!coverage.length && <p className="text-sm">{t("providerBundle.agents.inactive")}</p>}
      {coverage.map((item) => {
        const pending = item.candidates.filter((candidate) => !item.conditional.some((row) => row.client === candidate.key));
        return (
          <section className="min-w-0 space-y-3" key={item.app}>
            <h3 className="flex flex-wrap items-center gap-2 text-sm font-semibold">
              {item.app === "claude" ? "Anthropic" : item.app === "codex" ? "OpenAI" : "Gemini"} API
              {item.restriction && (
                <span className="text-xs font-normal text-muted-foreground">
                  {t(`providerBundle.agents.${item.restriction}`)}
                </span>
              )}
            </h3>
            {!item.known && <span className="text-xs text-muted-foreground">{t("providerBundle.agents.unknown")}</span>}
            {!!(item.reviews.length + item.conditional.length) && (
              <ul className="divide-y rounded-md border">
                {groupClientEvidence(item).map(({ entry, protocols }) => (
                  <li key={reviewKey(entry)} className="space-y-2 p-3">
                    <Evidence entry={entry} protocols={protocols} />
                    {!!entry.history.length && (
                      <details className="space-y-2">
                        <summary className="cursor-pointer text-xs text-muted-foreground">
                          {t("providerBundle.agents.previous")} ({entry.history.length})
                        </summary>
                        {entry.history.map((old) => (
                          <Evidence entry={old} key={reviewKey(old)} />
                        ))}
                      </details>
                    )}
                  </li>
                ))}
                {item.conditional.map((entry) => (
                  <li key={reviewKey(entry)} className="p-3">
                    <Evidence entry={entry} conditional />
                  </li>
                ))}
              </ul>
            )}
            {!!pending.length && (
              <div className="space-y-2 text-xs text-muted-foreground">
                <p>
                  {t("providerBundle.agents.pending")} · {t("providerBundle.agents.pendingHint")}
                </p>
                <ul className="flex flex-wrap gap-x-4 gap-y-1.5">
                  {pending.map(({ key, protocols }) => (
                    <li key={key} className="inline-flex flex-wrap items-center gap-x-1.5">
                      <AgentClientName family={key} />
                      <span className="text-[11px]">{protocols.map((p) => PROTOCOL_NAMES[p]).join(" / ")}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </section>
        );
      })}
      {bundleId && (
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
                  aria-pressed={preset === value}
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
          <ClientStatsTable range={{ preset }} filters={{ bundleId }} refreshIntervalMs={0} compact />
        </section>
      )}
    </div>
  );
}

const STATUS_CLASS: Record<ClientCompatibilityEntry["status"], string> = {
  supported: "text-emerald-700 dark:text-emerald-400",
  partial: "text-amber-700 dark:text-amber-400",
  known_issue: "text-orange-700 dark:text-orange-400",
  unsupported: "text-muted-foreground",
};
