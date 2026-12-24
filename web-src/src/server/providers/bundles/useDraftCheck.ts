import { useCallback, useEffect, useRef, useState } from "react";

import { providersApi, type ProviderDraftProbe, type ProviderDraftSurfaceCheck } from "@/lib/api/providers";
import { profileById, type CoreProviderApp } from "@/server/providerRegistry";
import {
  bundleProbeModel,
  effectiveSurfacePolicy,
  toProviderBundleWriteDraft,
  type BundleValidationField,
  type BundleValidationIssue,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";

/** What must be right before the upstream can be contacted at all. */
const CONNECTION_FIELDS = new Set<BundleValidationField>([
  "account",
  "credential",
  "surfaceSecret",
  "awsRegion",
  "endpoint",
  "customBinding",
  "authField",
  "headers",
  "surfaces",
]);

export function connectionIssue(issues: BundleValidationIssue[]): BundleValidationIssue | undefined {
  return issues.find((issue) => CONNECTION_FIELDS.has(issue.field));
}

/** Settings a check does not depend on must not keep it from running. */
export function checkableDraft(draft: ProviderBundleEditorDraft): ProviderBundleEditorDraft {
  const model = (value: string) => value.trim() || "unset";
  const seconds = (value: string) => (/^[1-9]\d{0,2}$/.test(value.trim()) ? value : "");
  return {
    ...draft,
    name: draft.name.trim() || "Draft",
    testModel: "",
    surfaceTestModels: { claude: "", codex: "", gemini: "" },
    requestFilter: undefined,
    upstreamModel: draft.modelPolicy === "single" ? model(draft.upstreamModel) : draft.upstreamModel,
    transport: {
      timeoutSeconds: seconds(draft.transport.timeoutSeconds),
      streamFirstByteTimeoutSeconds: seconds(draft.transport.streamFirstByteTimeoutSeconds),
      streamIdleTimeoutSeconds: seconds(draft.transport.streamIdleTimeoutSeconds),
    },
    surfaces: draft.surfaces.map((surface) => ({
      ...surface,
      requestFilter: undefined,
      upstreamModel: surface.modelPolicy === "single" ? model(surface.upstreamModel) : surface.upstreamModel,
    })),
  };
}

const NOT_CHAT = /embed|rerank|moderation|whisper|tts|audio|speech|image|dall-e|video|realtime|transcri/i;

/** The model a test message should use, preferring one the upstream listed. */
export function checkModel(
  draft: ProviderBundleEditorDraft,
  app: CoreProviderApp,
  listed: string[],
  globalDefault?: string,
): string | undefined {
  const surface = draft.surfaces.find((item) => item.app === app);
  const policy = surface && effectiveSurfacePolicy(draft, surface);
  const fixed = policy?.modelPolicy === "single" ? policy.upstreamModel.trim() : "";
  if (fixed) return fixed;
  const probe = bundleProbeModel(draft, app, globalDefault).effectiveModel;
  if (!listed.length || (probe && listed.includes(probe.replace(/[@#].+$/, "")))) return probe;
  return listed.find((id) => !NOT_CHAT.test(id)) ?? listed[0];
}

/** A fixed model missing from the list just read fails on every request. */
export function unlistedModels(
  draft: ProviderBundleEditorDraft,
  results: ProviderDraftSurfaceCheck[],
): string[] {
  const missing = results.flatMap(({ app, models, upstreamChecked, outcome }) => {
    const surface = draft.surfaces.find((item) => item.app === app);
    const policy = surface && effectiveSurfacePolicy(draft, surface);
    const fixed = policy?.modelPolicy === "single" ? policy.upstreamModel.trim() : "";
    if (!fixed || !models.length || !upstreamChecked || outcome !== "success") return [];
    // Effort and tier suffixes belong to the Client, not to the upstream's IDs.
    const id = fixed.replace(/[@#].+$/, "");
    return models.some((model) => model.id === id || model.upstreamModel === id) ? [] : [fixed];
  });
  return [...new Set(missing)];
}

export interface DraftCheckState {
  probe: ProviderDraftProbe;
  running: boolean;
  results: ProviderDraftSurfaceCheck[];
  /** The Client itself could not run the check. */
  error?: string;
}

/**
 * Checks the connection exactly as it is filled in, before anything is saved.
 * A result describes one set of inputs and disappears when they change.
 */
export function useDraftCheck(
  draft: ProviderBundleEditorDraft,
  globalTestModels?: Partial<Record<CoreProviderApp, string>>,
) {
  const [state, setState] = useState<DraftCheckState | null>(null);
  const request = useRef<AbortController | null>(null);
  const stop = useCallback(() => {
    request.current?.abort();
    request.current = null;
  }, []);
  const reset = useCallback(() => {
    stop();
    setState(null);
  }, [stop]);
  useEffect(() => stop, [stop]);

  // Primitive inputs only, always the same number of them.
  const surfaceInputs = (["claude", "codex", "gemini"] as const).flatMap((app) => {
    const surface = draft.surfaces.find((item) => item.app === app);
    return [
      surface?.enabled,
      surface?.endpoint,
      surface?.secret.value,
      surface?.customBinding?.upstreamProtocol,
      surface?.customBinding?.authScheme,
      surface?.driverOptions.apiKeyField,
      surface?.driverOptions.customUserAgent,
      surface?.headers,
    ];
  });
  useEffect(reset, [
    reset,
    draft.id,
    draft.familyId,
    draft.endpoint,
    draft.awsRegion,
    draft.accountId,
    draft.secrets,
    ...surfaceInputs,
  ]);

  const run = async (probe: ProviderDraftProbe) => {
    stop();
    const controller = new AbortController();
    request.current = controller;
    const known = state?.results ?? [];
    const models = (app: CoreProviderApp) => known.find((item) => item.app === app)?.models ?? [];
    setState({ probe, running: true, results: known });
    try {
      const bundle = toProviderBundleWriteDraft(checkableDraft(draft));
      const checks =
        probe === "models"
          ? [providersApi.checkBundleDraft(bundle, { probe }, controller.signal)]
          : draft.surfaces
              .filter((surface) => surface.enabled && profileById(surface.profileId))
              .map(({ app }) =>
                providersApi.checkBundleDraft(
                  bundle,
                  {
                    probe,
                    app,
                    model: checkModel(
                      draft,
                      app,
                      models(app).map((model) => model.upstreamModel),
                      globalTestModels?.[app],
                    ),
                  },
                  controller.signal,
                ),
              );
      const results = (await Promise.all(checks)).flatMap((check) => check.results);
      if (controller.signal.aborted) return;
      setState({
        probe,
        running: false,
        // A test message returns no list; keep the one already found.
        results: results.map((item) => (item.models.length ? item : { ...item, models: models(item.app) })),
      });
    } catch (error) {
      if (controller.signal.aborted) return;
      setState({
        probe,
        running: false,
        results: [],
        error: error instanceof Error ? error.message : String(error),
      });
    } finally {
      if (request.current === controller) request.current = null;
    }
  };
  return { state, run, reset };
}

export type DraftCheckControl = ReturnType<typeof useDraftCheck>;

export type CheckVerdict = "ok" | "unknown" | "failed";

/** An upstream without a model list is no proof that its Key or address is wrong. */
export function checkVerdict(result: ProviderDraftSurfaceCheck, probe: ProviderDraftProbe): CheckVerdict {
  if (result.outcome === "success") return result.upstreamChecked || probe === "request" ? "ok" : "unknown";
  if (result.outcome === "unsupported") return "unknown";
  return probe === "models" && [404, 405, 501].includes(result.statusCode ?? 0) ? "unknown" : "failed";
}
