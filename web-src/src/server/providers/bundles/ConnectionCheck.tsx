import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { AlertTriangle, CheckCircle2, CircleHelp, LoaderCircle, Plug, XCircle } from "lucide-react";

import { serviceAdvice } from "@/components/providers/healthExplanation";
import { Button } from "@/components/ui/button";
import type { ProviderDraftProbe, ProviderDraftSurfaceCheck } from "@/lib/api/providers";
import { cn } from "@/lib/utils";
import { APP_LABELS } from "./bundleApps";
import { checkVerdict, type CheckVerdict, type DraftCheckControl } from "./useDraftCheck";

const VERDICT = {
  warning: { icon: AlertTriangle, className: "text-amber-700 dark:text-amber-400" },
  ok: { icon: CheckCircle2, className: "text-emerald-700 dark:text-emerald-400" },
  unknown: { icon: CircleHelp, className: "text-muted-foreground" },
  failed: { icon: XCircle, className: "text-destructive" },
} as const;

export function CheckButton({
  running,
  disabled,
  onClick,
  label,
}: {
  running: boolean;
  disabled?: boolean;
  onClick: () => void;
  label?: string;
}) {
  const { t } = useTranslation();
  return (
    <Button
      type="button"
      variant="outline"
      id="bundle-check"
      className="h-9 shrink-0"
      disabled={disabled || running}
      onClick={onClick}
    >
      {running ? (
        <LoaderCircle className="mr-1.5 h-4 w-4 animate-spin" />
      ) : (
        <Plug className="mr-1.5 h-4 w-4" />
      )}
      {running ? t("providerSetup.checking") : (label ?? t("providerSetup.check"))}
    </Button>
  );
}

function describe(result: ProviderDraftSurfaceCheck, probe: ProviderDraftProbe, t: TFunction): string {
  if (result.failureReason) return t(`usage.serviceFailure.${result.failureReason}`);
  const verdict = checkVerdict(result, probe);
  if (verdict === "ok")
    return probe === "request"
      ? t("providerSetup.replied", { model: result.model ?? "", ms: result.latencyMs })
      : t("providerSetup.reachable", { count: result.models.length, ms: result.latencyMs });
  if (verdict === "unknown")
    return t(result.models.length ? "providerSetup.builtinDirectory" : "providerSetup.noDirectory", {
      count: result.models.length,
    });
  return [
    t("providerSetup.outcome." + result.outcome),
    result.statusCode && result.outcome !== "timeout" ? `HTTP ${result.statusCode}` : "",
  ]
    .filter(Boolean)
    .join(" · ");
}

export function CheckLine({
  check,
  result,
  probe,
  label,
}: {
  check: DraftCheckControl;
  result: ProviderDraftSurfaceCheck;
  probe: ProviderDraftProbe;
  label?: string;
}) {
  const { t } = useTranslation();
  const verdict: CheckVerdict = checkVerdict(result, probe);
  const warning = check.warnings.find(({ app }) => app === result.app);
  const { icon: Icon, className } = VERDICT[warning ? "warning" : verdict];
  return (
    <div className={cn("flex min-w-0 items-start gap-1.5 text-xs", className)}>
      <Icon aria-hidden className="mt-px h-3.5 w-3.5 shrink-0" />
      <div className="min-w-0 [overflow-wrap:anywhere]">
        {label && <span className="font-medium">{label} · </span>}
        {describe(result, probe, t)}
        {warning && !warning.fixed && (
          <div className="mt-1 flex min-w-0 flex-wrap items-center gap-1.5">
            <span>{t(`providerSetup.missingModels.${result.app}`)}</span>
            <Button type="button" size="sm" variant="outline"
              className="h-auto max-w-full whitespace-normal py-1 text-xs [overflow-wrap:anywhere]"
              onClick={() => check.fixModel(result.app)}>
              {t("providerSetup.fixModel")}
            </Button>
          </div>
        )}
        {result.failureReason ? (
          <span className="mt-0.5 block text-muted-foreground">{serviceAdvice(result.failureReason, result, t)}</span>
        ) : verdict === "failed" && result.message && (
          <span className="mt-0.5 block text-muted-foreground">{result.message}</span>
        )}
      </div>
    </div>
  );
}

/** Interfaces with the same answer read as one line. */
function grouped(results: ProviderDraftSurfaceCheck[], probe: ProviderDraftProbe) {
  const groups = new Map<string, ProviderDraftSurfaceCheck[]>();
  for (const result of results) {
    const key = JSON.stringify([
      checkVerdict(result, probe),
      result.failureReason,
      result.failureReason && result.profileId,
      result.outcome,
      result.statusCode,
      result.message,
      result.model,
      result.models.length,
    ]);
    groups.set(key, [...(groups.get(key) ?? []), result]);
  }
  return [...groups.values()];
}

/** The answer to 检测, placed right under the field it belongs to. */
export function CheckResults({
  check,
  onRequest,
  perInterface,
  onOpenModels,
}: {
  check: DraftCheckControl;
  onRequest: () => void;
  /** The lines are shown on the interface cards instead. */
  perInterface?: boolean;
  onOpenModels: () => void;
}) {
  const { t } = useTranslation();
  const [listed, setListed] = useState(false);
  const { state, warnings } = check;
  const unlisted = [...new Set(warnings.flatMap(({ fixed }) => fixed ? [fixed] : []))];
  if (!state) return null;
  const { probe, results, running, error } = state;
  const models = [...new Set(results.flatMap((result) => result.models.map((model) => model.id)))];
  const groups = grouped(results, probe);
  const verdicts = results.map((result) => checkVerdict(result, probe));
  const passed = verdicts.filter((verdict) => verdict === "ok").length;
  const canSend = !running && probe === "models" && verdicts.some((verdict) => verdict !== "failed");
  return (
    <div role="status" className="space-y-2 rounded-md bg-muted/40 px-3 py-2.5">
      {running ? (
        <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <LoaderCircle className="h-3.5 w-3.5 animate-spin" />
          {t(probe === "request" ? "providerSetup.sending" : "providerSetup.checkingUpstream")}
        </p>
      ) : error ? (
        <p className="text-xs text-destructive [overflow-wrap:anywhere]">{error}</p>
      ) : perInterface && results.length > 1 ? (
        <p
          className={cn(
            "text-xs font-medium",
            warnings.length ? VERDICT.warning.className
              : passed === results.length ? VERDICT.ok.className
              : verdicts.includes("failed")
                ? VERDICT.failed.className
                : VERDICT.unknown.className,
          )}
        >
          {warnings.length
            ? t(passed === results.length ? "providerSetup.needsModel" : "providerSetup.someNeedModel",
                { passed, total: results.length, missing: warnings.length })
            : t("providerSetup.passed", { passed, total: results.length })}
        </p>
      ) : (
        groups.map((group) => (
          <CheckLine
            check={check}
            key={group[0].app}
            result={group[0]}
            probe={probe}
            label={groups.length > 1 ? group.map((result) => APP_LABELS[result.app]).join(" / ") : undefined}
          />
        ))
      )}
      {!running && unlisted.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-amber-700 dark:text-amber-400">
          <span className="min-w-0 [overflow-wrap:anywhere]">
            {t("providerSetup.unlisted", { models: unlisted.join(", ") })}
          </span>
          <Button type="button" size="sm" variant="outline" className="h-8 text-xs" onClick={onOpenModels}>
            {t("providerSetup.changeModel")}
          </Button>
        </div>
      )}
      {!running && (canSend || models.length > 0) && (
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
          {canSend && (
            <span className="inline-flex flex-wrap items-center gap-2">
              <Button type="button" size="sm" variant="outline" className="h-8 text-xs" onClick={onRequest}>
                {t("providerSetup.sendTest")}
              </Button>
              <span className="text-xs text-muted-foreground">{t("providerSetup.sendTestHint")}</span>
            </span>
          )}
          {models.length > 0 && (
            <Button
              type="button"
              size="sm"
              variant="link"
              className="h-8 px-0 text-xs"
              aria-expanded={listed}
              onClick={() => setListed(!listed)}
            >
              {t(listed ? "providerSetup.hideModels" : "providerSetup.showModels", { count: models.length })}
            </Button>
          )}
        </div>
      )}
      {!running && listed && models.length > 0 && (
        <ul
          aria-label={t("providerSetup.modelList")}
          tabIndex={0}
          className="flex max-h-40 flex-wrap gap-1.5 overflow-y-auto focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          {models.map((id) => (
            <li
              key={id}
              className="max-w-full rounded border bg-background px-1.5 py-0.5 font-mono text-[11px] [overflow-wrap:anywhere]"
            >
              {id}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
