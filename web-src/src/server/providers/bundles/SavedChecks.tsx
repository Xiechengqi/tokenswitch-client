import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Image as ImageIcon,
  Info,
  Loader2,
  Play,
  Wifi,
  Wrench,
  XCircle,
} from "lucide-react";
import { useProviderHealth } from "@/lib/query/providerHealth";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { ProviderHealthBadge } from "@/components/providers/ProviderHealthBadge";
import { checkReason, healthAdvice, healthDetails, healthReason, serviceAdvice } from "@/components/providers/healthExplanation";
import { useModelTest } from "@/hooks/useModelTest";
import { useStreamCheck } from "@/hooks/useStreamCheck";
import type { StreamCheckResult } from "@/lib/api/model-test";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { supportsConnectivity, supportsModelTest } from "./bundleChecks";
import { zenModelCatalogKey } from "./ZenModelSelector";

type CheckKind = "network" | "model" | "images" | "tools";

const CHECK_ICONS = { network: Wifi, model: Cpu, images: ImageIcon, tools: Wrench } as const;

function defaultApp(bundle: ProviderBundleView): CoreProviderApp | undefined {
  return bundle.enabledApps.includes(bundle.testApp) ? bundle.testApp : bundle.enabledApps[0];
}

/**
 * Provider diagnostics: this Client calls the upstream directly with the saved
 * configuration, bypassing Router and the Share. Every check targets one App.
 * Pass `app` to follow an App chosen elsewhere; otherwise the block lets the
 * user pick among the enabled Apps.
 */
export function SavedChecks({
  bundle,
  dirty,
  app: fixedApp,
}: {
  bundle: ProviderBundleView;
  dirty: boolean;
  app?: CoreProviderApp;
}) {
  const { t } = useTranslation();
  const [picked, setPicked] = useState<CoreProviderApp | undefined>();
  const app =
    fixedApp ?? (picked && bundle.enabledApps.includes(picked) ? picked : defaultApp(bundle));
  return (
    <div className="space-y-3">
      <p className="text-xs leading-relaxed text-muted-foreground">{t("upstreamChecks.intro")}</p>
      {dirty && (
        <div className="flex items-start gap-2 rounded-lg border border-warning/30 bg-warning/10 px-3 py-2 text-xs">
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-warning" />
          {t("upstreamChecks.dirty")}
        </div>
      )}
      {!fixedApp && bundle.enabledApps.length > 1 && (
        <div role="group" aria-label={t("usage.surface")} className="inline-flex flex-wrap gap-1 rounded-lg bg-muted p-1">
          {bundle.enabledApps.map((item) => (
            <button
              key={item}
              type="button"
              aria-pressed={item === app}
              onClick={() => setPicked(item)}
              className={cn(
                "inline-flex h-7 items-center gap-1.5 rounded-md px-3 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                item === app
                  ? "bg-background text-foreground shadow-sm"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              <AppLogo app={item} size={14} />
              {APP_LABELS[item]}
            </button>
          ))}
        </div>
      )}
      {app ? (
        <AppChecks key={app} bundle={bundle} app={app} />
      ) : (
        <p className="text-xs text-muted-foreground">{t("health.unsupported")}</p>
      )}
    </div>
  );
}

function AppChecks({ bundle, app }: { bundle: ProviderBundleView; app: CoreProviderApp }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const resource = bundle.enabledApps.includes(app) ? bundle.surfaces[app] : undefined;
  const { role, commands } = useWorkspaceScope();
  const { data: health } = useProviderHealth(
    !commands || commands.has("get_provider_health") ? resource?.provider.id ?? "" : "", app,
  );
  const zen = bundle.familyId === "family.opencode_zen";
  // Provider diagnostics use the saved probe, independent of a one-shot Share test.
  const needsZenModel =
    zen && resource?.runtime?.modelPolicy.mode === "passthrough" && !resource.runtime.testModel;
  const network = resource && supportsConnectivity(resource) ? resource : undefined;
  const model = resource && !needsZenModel && supportsModelTest(resource) ? resource : undefined;
  const failureDisplay = zen ? "toast" : "inline";
  const { checkProvider, isChecking } = useStreamCheck(app, failureDisplay);
  const modelTest = useModelTest(app, failureDisplay);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  const [results, setResults] = useState<Partial<Record<CheckKind, StreamCheckResult | null>>>({});
  const [running, setRunning] = useState<CheckKind>();
  const busy = !!(
    running ||
    (network && isChecking(network.provider.id)) ||
    (model && modelTest.isTesting(model.provider.id))
  );
  const label = (kind: CheckKind) => t("upstreamChecks." + kind + "Title") + " · " + APP_LABELS[app];

  async function start(kind: CheckKind, run: (signal: AbortSignal) => Promise<StreamCheckResult | null>) {
    if (request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setRunning(kind);
    setResults((prev) => {
      const next = { ...prev };
      delete next[kind];
      return next;
    });
    const value = await run(controller.signal);
    request.current = null;
    if (controller.signal.aborted) return;
    setRunning(undefined);
    // Both successful probes and rate limits can change the catalog observations.
    if (value && kind !== "network" && zen) {
      void client.invalidateQueries({ queryKey: zenModelCatalogKey, exact: true });
    }
    setResults((prev) => ({ ...prev, [kind]: value }));
  }

  const checks: { kind: CheckKind; run: (signal: AbortSignal) => Promise<StreamCheckResult | null> }[] = [];
  if (network && (!commands || commands.has("stream_check_provider")))
    checks.push({
      kind: "network",
      run: (signal) => checkProvider(network.provider.id, bundle.name, signal),
    });
  if (model && (!commands || commands.has("model_test_provider"))) {
    checks.push({
      kind: "model",
      run: (signal) =>
        modelTest.testProvider(model.provider.id, bundle.name + " / " + APP_LABELS[app], undefined, signal),
    });
    if (zen)
      for (const kind of ["images", "tools"] as const)
        checks.push({
          kind,
          run: (signal) => modelTest.testProvider(model.provider.id, bundle.name, kind, signal),
        });
  }

  return (
    <div className="space-y-3">
      {resource && health?.checked_at && (
        <section className="min-w-0 space-y-1.5 rounded-lg border p-3 text-xs [overflow-wrap:anywhere]">
          <div className="flex flex-wrap items-center gap-2">
            <strong>{t("health.lastCheck")}</strong>
            <ProviderHealthBadge health={health} />
            {healthReason(health, t)}
          </div>
          {health.status === "unhealthy" && <p>{healthAdvice(health, resource, t)}</p>}
          <p className="text-muted-foreground">{healthDetails(health, t).join(" · ")}</p>
          {role === "owner" && health.status === "unhealthy" && health.failure_reason !== "response" && health.last_error && (
            <RawError key={health.checked_at} message={health.last_error} />
          )}
        </section>
      )}
      {checks.length > 0 && (
        <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border">
          {checks.map(({ kind, run }) => {
            const Icon = CHECK_ICONS[kind];
            const result = results[kind];
            const testModel = kind === "model" ? resource?.runtime?.testModel : undefined;
            return (
              <li key={kind} className="flex items-start gap-3 px-3 py-3">
                <div className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
                  <Icon className="size-3.5" />
                </div>
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                    <span className="text-sm font-medium">{t("upstreamChecks." + kind + "Title")}</span>
                    {testModel && (
                      <code className="break-all rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
                        {testModel}
                      </code>
                    )}
                  </div>
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    {t("upstreamChecks." + kind + "Desc")}
                  </p>
                  {result !== undefined && <CheckResult kind={kind} result={result} profileId={resource?.profileId} />}
                </div>
                <Button
                  size="sm"
                  type="button"
                  variant="outline"
                  className="h-8 shrink-0"
                  aria-label={label(kind)}
                  title={label(kind)}
                  disabled={busy}
                  onClick={() => void start(kind, run)}
                >
                  {running === kind ? (
                    <Loader2 className="size-3.5 animate-spin" />
                  ) : (
                    <Play className="size-3.5" />
                  )}
                  {t("upstreamChecks.run")}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      {needsZenModel && (
        <div className="flex items-start gap-2 rounded-lg border border-border bg-muted/50 px-3 py-2 text-xs text-muted-foreground">
          <Info className="mt-0.5 size-3.5 shrink-0" />
          {t("connection.zenSavedProbe", { app: APP_LABELS[app] })}
        </div>
      )}
      {checks.length === 0 && !needsZenModel && (
        <p className="text-xs text-muted-foreground">
          {t("upstreamChecks.unsupported", { app: APP_LABELS[app] })}
        </p>
      )}
    </div>
  );
}

function RawError({ message }: { message: string }) {
  const { t } = useTranslation();
  return (
    <details className="min-w-0 basis-full">
      <summary className="cursor-pointer text-muted-foreground">{t("connection.viewRaw")}</summary>
      <pre className="mt-1 select-text whitespace-pre-wrap break-all rounded bg-muted p-2">{message}</pre>
    </details>
  );
}

function CheckResult({ kind, result, profileId }: { kind: CheckKind; result: StreamCheckResult | null; profileId?: string | null }) {
  const { t } = useTranslation();
  const ok = !!result?.success;
  const reason = checkReason(result?.errorCategory);
  return (
    <div
      role="status"
      className={cn(
        "mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-md px-2 py-1.5 text-xs",
        ok ? "bg-success/10" : "bg-danger/10",
      )}
    >
      <span className={cn("inline-flex items-center gap-1 font-medium", ok ? "text-success" : "text-danger")}>
        {ok ? <CheckCircle2 className="size-3.5" /> : <XCircle className="size-3.5" />}
        {t(ok ? (kind === "network" ? "bundleActions.reachable" : "connection.ok") : "connection.failed")}
      </span>
      {!ok && <span>{t(`usage.serviceFailure.${reason}`)}</span>}
      {!ok && (
        <span className="basis-full [overflow-wrap:anywhere]">{serviceAdvice(reason, { profileId }, t)}</span>
      )}
      <span className="flex min-w-0 flex-wrap gap-x-3 font-mono text-muted-foreground">
        {result?.httpStatus && <span>HTTP {result.httpStatus}</span>}
        {result?.modelUsed && <span className="break-all">{result.modelUsed}</span>}
        {result?.responseTimeMs != null && <span>{result.responseTimeMs} ms</span>}
      </span>
      {/* Keep response payloads and model errors that were never shown out of the DOM. */}
      {!ok && result?.message && !result.errorCategory?.startsWith("upstream_response_") && reason !== "model" && (
        <RawError message={result.message} />
      )}
    </div>
  );
}
