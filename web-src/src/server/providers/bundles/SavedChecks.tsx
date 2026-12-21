import { useState, useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useModelTest } from "@/hooks/useModelTest";
import { useStreamCheck } from "@/hooks/useStreamCheck";
import type { StreamCheckResult } from "@/lib/api/model-test";
import type { ProviderBundleView } from "@/lib/api/providers";
import { Button } from "@/components/ui/button";
import { APP_LABELS } from "./bundleApps";
import { providerBundleTestResource } from "./bundleCard";
import { operationResource, supportsConnectivity, supportsModelTest } from "./bundleChecks";
import { zenModelCatalogKey } from "./ZenModelSelector";

export function SavedChecks({ bundle, dirty }: { bundle: ProviderBundleView; dirty: boolean }) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const link = operationResource(bundle, supportsConnectivity);
  const configured = providerBundleTestResource(bundle);
  // Provider diagnostics use the saved probe, independent of a one-shot Share test.
  const needsZenModel = bundle.familyId === "family.opencode_zen"
    && configured?.runtime?.modelPolicy.mode === "passthrough" && !configured.runtime.testModel;
  const model = configured && !needsZenModel && supportsModelTest(configured) ? configured : undefined;
  const { checkProvider, isChecking } = useStreamCheck(link?.app ?? bundle.testApp);
  const modelTest = useModelTest(bundle.testApp);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  const [results, setResults] = useState<Record<string, StreamCheckResult | null>>({});
  const busy = !!(
    (link && isChecking(link.provider.id)) ||
    (model && modelTest.isTesting(model.provider.id))
  );
  function check(
    key: string,
    label: string,
    run: (signal: AbortSignal) => Promise<StreamCheckResult | null>,
  ) {
    const result = results[key];
    return (
      <div key={key}>
        <Button
          size="sm"
          type="button"
          variant="outline"
          disabled={busy}
          onClick={async () => {
            if (request.current) return;
            const controller = new AbortController();
            request.current = controller;
            setResults((prev) => {
              const next = { ...prev };
              delete next[key];
              return next;
            });
            const value = await run(controller.signal);
            request.current = null;
            if (controller.signal.aborted) return;
            // Both successful probes and rate limits can change the catalog observations.
            if (value && key !== "network" && bundle.familyId === "family.opencode_zen") {
              void client.invalidateQueries({ queryKey: zenModelCatalogKey, exact: true });
            }
            setResults((prev) => ({ ...prev, [key]: value }));
          }}
        >
          {label}
        </Button>
        {result !== undefined && (
          <p role="status" className="mt-1 break-words text-xs">
            {[
              t(
                result?.success
                  ? key === "network"
                    ? "bundleActions.reachable"
                    : "connection.ok"
                  : "connection.failed",
              ),
              result?.httpStatus && "HTTP " + result.httpStatus,
              result?.modelUsed,
              result?.responseTimeMs != null && result.responseTimeMs + " ms",
              result?.errorCategory,
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
        )}
      </div>
    );
  }
  return (
    <div className="space-y-3 py-3">
      <p className="text-xs text-muted-foreground">
        {t(dirty ? "providerEdit.savedOnly" : "providerEdit.checkSaved")} {t("bundleActions.explain")}
      </p>
      {link &&
        check("network", t("bundleActions.network") + " · " + APP_LABELS[link.app], (signal) =>
          checkProvider(link.provider.id, bundle.name, signal),
        )}
      {model &&
        check("model", t("bundleActions.model") + " · " + APP_LABELS[model.app], (signal) =>
          modelTest.testProvider(
            model.provider.id,
            bundle.name + " / " + APP_LABELS[model.app],
            undefined,
            signal,
          ),
        )}
      {model &&
        bundle.familyId === "family.opencode_zen" &&
        (["images", "tools"] as const).map((kind) =>
          check(
            kind,
            t(kind === "images" ? "zenModels.imageProbe" : "zenModels.toolProbe") +
              " · " +
              APP_LABELS[model.app],
            (signal) => modelTest.testProvider(model.provider.id, bundle.name, kind, signal),
          ),
        )}
      {needsZenModel && (
        <p className="text-xs text-muted-foreground">
          {t("connection.zenSavedProbe", { app: APP_LABELS[bundle.testApp] })}
        </p>
      )}
      {!needsZenModel && !model && !link && t("health.unsupported")}
    </div>
  );
}
