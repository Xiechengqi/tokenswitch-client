import { useEffect, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { CheckCircle2, ChevronRight } from "lucide-react";
import type { ServerNavigation } from "@/hooks/useServerNavigation";
import { AGENT_CLIENT_FAMILIES } from "@/lib/agentClients";
import { cn } from "@/lib/utils";
import type { SetupStep } from "@/lib/shareConnection";
import type { UsageRequest } from "@/types/usage";
import { formatRelativeTime } from "@/utils/providerQuotaUi";
import { Button } from "./ui/button";
import { ConnectionFailure } from "./ConnectionDiagnosis";
import { disabledTools, getLocaleFromLanguage } from "./usage/format";
import type { useToolConnection } from "./useToolConnection";

function toolName(row: UsageRequest, version = false) {
  if (row.clientFamily === "other") return;
  const name = AGENT_CLIENT_FAMILIES.find(f => f.key === row.clientFamily)?.displayName;
  if (name && version && row.clientVersion) return name + " " + row.clientVersion;
  return name;
}

interface ToolStatusProps {
  step: RefObject<HTMLDivElement>;
  watch: ReturnType<typeof useToolConnection>;
  tool: string;
  personal: boolean;
}

export function ToolConnectionBar({ panel, step, watch, tool, personal }: ToolStatusProps & {
  panel: RefObject<HTMLDivElement>;
}) {
  const { t } = useTranslation();
  const [outside, setOutside] = useState(false);
  useEffect(() => {
    if (!panel.current || !step.current || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([entry]) => setOutside(!entry.isIntersecting), { root: panel.current });
    observer.observe(step.current);
    return () => observer.disconnect();
  }, [panel, step]);
  if (!outside) return null;

  const { request, unavailable, paused } = watch;
  const success = request?.outcome === "success";
  const label = paused ? t("connection.waitPaused")
    : unavailable ? t("connection.historyUnavailable")
    : !request ? t("connection.waitingBrief", { tool })
    : !success ? t("connection.failedBrief")
    : [t(personal ? "connection.toolConnected" : "connection.received"),
      !personal && t("connection.ok"), toolName(request, true)].filter(Boolean).join(" · ");
  return (
    <button type="button" onClick={() => step.current?.scrollIntoView({ block: "center" })}
      className={cn("flex w-full min-w-0 shrink-0 items-center gap-2 border-t border-border bg-muted/40 px-5 py-2 text-left text-xs font-medium hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring sm:px-6",
        success && "text-emerald-700 dark:text-emerald-400")}>
      {success && <CheckCircle2 aria-hidden className="size-4 shrink-0" />}
      <span className="min-w-0 flex-1 truncate">{label}</span>
      <ChevronRight aria-hidden className="size-4 shrink-0" />
    </button>
  );
}

export function ToolConnectionStep({ step, watch, steps, tool, personal, navigation, searchVisible }: ToolStatusProps & {
  searchVisible: boolean;
  steps: SetupStep[];
  navigation?: ServerNavigation;
}) {
  const { t, i18n } = useTranslation();
  const { request, previous, now, tips, unavailable, paused, since } = watch;
  if (watch.hidden) return null;
  const searchAdvice = request?.app === "codex"
    ? searchVisible ? "connection.searchFix" : "connection.searchConfig"
    : searchVisible ? "connection.searchAbove" : "connection.searchAsk";
  const files = steps.flatMap(step => step.path ?? []);
  const success = request?.outcome === "success";
  const model = request?.requestedModel || request?.model || request?.actualModel;
  const summary = request && [
    t(success && personal ? "connection.toolConnected" : "connection.received"),
    success && !personal && t("connection.ok"),
    formatRelativeTime(request.completedAtMs || request.startedAtMs, now, t),
    toolName(request, true),
    model !== "unknown" && model,
  ].filter(Boolean).join(" · ");

  function lastSuccess(row: UsageRequest) {
    const date = new Date(row.completedAtMs || row.startedAtMs);
    const locale = getLocaleFromLanguage(i18n.language);
    const time = date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
    const day = date.toDateString() === new Date(since ?? now).toDateString()
      ? t("connection.today") : date.toLocaleDateString(locale, { month: "short", day: "numeric" });
    return [t("connection.lastSuccess", { day, time }), toolName(row)].filter(Boolean).join(" · ");
  }

  return (
    <div ref={step} className="min-w-0 space-y-1.5 rounded-lg border border-border p-3 text-xs leading-relaxed [overflow-wrap:anywhere]">
      <p className="font-medium">{steps.length + 1}. {t("connection.sendMessage")}</p>
      <div role="status" className="space-y-1.5">
        {request ? success ? (
          <p className="flex items-start gap-1.5 font-medium text-emerald-700 dark:text-emerald-400">
            <CheckCircle2 aria-hidden className="mt-0.5 size-4 shrink-0" />
            <span>{summary}</span>
          </p>
        ) : request.shareBlock?.reason === "capability_disabled" || request.failureKind === "SHARE_CAPABILITY_DISABLED" ? (
          <>
            <p>{t("connection.toolBlocked", { tool, operation: disabledTools(t, request.shareBlock?.operations) })}</p>
            <p>{t(request.shareBlock?.operations?.includes("tool.web_search") ? searchAdvice : "connection.toolFix")}</p>
          </>
        ) : (
          <>
            <p>{summary}</p>
            <ConnectionFailure request={request} navigation={navigation} onDetailChange={watch.setInspecting} />
          </>
        ) : (
          <>
            {!unavailable && !paused && <p>{t("connection.waitingForTool", { tool })}</p>}
            {previous && <p className="text-muted-foreground">{lastSuccess(previous)}</p>}
            {tips && !unavailable && (
              <ol className="list-decimal space-y-1 pl-5 text-muted-foreground">
                <li>{t("connection.restartTool", { tool })}</li>
                <li>{files.length
                  ? t("connection.checkFiles", { paths: files.join(t("connection.fileSeparator")) })
                  : t("connection.sameTerminal")}</li>
                <li>{t("connection.checkKey")}</li>
              </ol>
            )}
          </>
        )}
        {unavailable && <p>{t("connection.historyUnavailable")}</p>}
        {paused && <p>{t("connection.waitPaused")}</p>}
      </div>
      {paused && <Button size="sm" variant="outline" onClick={watch.resume}>{t("connection.keepWaiting")}</Button>}
    </div>
  );
}
