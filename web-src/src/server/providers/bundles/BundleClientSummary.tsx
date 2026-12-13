import { useTranslation } from "react-i18next";
import { AgentClientName } from "@/components/AgentClientName";
import { clientSummary, type ClientCoverage } from "@/lib/agentClients";
import { cn } from "@/lib/utils";

// Also rendered inside the ConfigCard disclosure button. Keep it non-interactive.
export function BundleClientSummary({ coverage, label }: { coverage: ClientCoverage[]; label?: boolean }) {
  const { t } = useTranslation();
  const summary = clientSummary(coverage);
  const pending = [...new Set(coverage.flatMap((item) => item.candidates.map((c) => c.key)))];
  const hasRecords = coverage.some((item) => item.reviews.length);
  const groups = [
    { key: "supported", text: t("providerBundle.clientStatus.supported"), color: "text-emerald-700 dark:text-emerald-400" },
    { key: "partial", text: t("providerBundle.clientStatus.partial"), color: "text-amber-700 dark:text-amber-400" },
    { key: "fixture", text: t("providerBundle.agents.fixture") },
  ];
  return (
    <span
      className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs leading-5 text-muted-foreground"
      data-agent-summary
    >
      {label && <span>{t("providerBundle.cardClients")}</span>}
      {groups.map(({ key, text, color }) => {
        const rows = [...summary].filter(([, status]) => key === status);
        return rows.length ? (
          <span key={key} className="inline-flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <span className={cn("font-medium", color)}>
              {text} {rows.length}
            </span>
            {rows.map(([client]) => (
              <span key={client} className="text-foreground">
                <AgentClientName family={client} />
              </span>
            ))}
          </span>
        ) : null;
      })}
      {!summary.size &&
        (!hasRecords && pending.length > 0 ? (
          <>
            <span>{t("providerBundle.agents.pending")}</span>
            {pending.slice(0, 3).map((client) => (
              <AgentClientName key={client} family={client} />
            ))}
            {pending.length > 3 && <span>+{pending.length - 3}</span>}
          </>
        ) : (
          <span>
            {!coverage.length
              ? t("providerBundle.agents.inactive")
              : hasRecords
                ? t("providerBundle.agents.noSupport")
                : t("providerBundle.agents.unknown")}
          </span>
        ))}
    </span>
  );
}
