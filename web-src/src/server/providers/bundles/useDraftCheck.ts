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

const CLIENT_MODELS = {
  claude: /^claude-/i,
  codex: /^(gpt-|o\d|codex)/i,
  gemini: /^gemini-/i,
};

function hasUpstreamList(result: ProviderDraftSurfaceCheck) {
  return result.outcome === "success" && result.upstreamChecked && result.models.length > 0;
}

export function modelWarnings(draft: ProviderBundleEditorDraft, results: ProviderDraftSurfaceCheck[]) {
  const warnings: { app: CoreProviderApp; fixed?: string }[] = [];
  for (const result of results) {
    const { app, models } = result;
    const surface = draft.surfaces.find((item) => item.app === app);
    if (!surface?.enabled || !hasUpstreamList(result)) continue;
    const policy = effectiveSurfacePolicy(draft, surface);
    if (policy.modelPolicy === "single") {
      const fixed = policy.upstreamModel.trim();
      const id = fixed.replace(/[@#].+$/, "");
      if (fixed && !models.some((model) => model.id === id || model.upstreamModel === id))
        warnings.push({ app, fixed });
    } else if (draft.familyId === "family.custom_http" && !models.some((model) => CLIENT_MODELS[app].test(model.upstreamModel))) {
      warnings.push({ app });
    }
  }
  return warnings;
}

/** Derive overrides for the write only, so changing the connection drops them too. */
export function withCheckedTestModels(
  draft: ProviderBundleEditorDraft,
  results: ProviderDraftSurfaceCheck[],
  defaults?: Partial<Record<CoreProviderApp, string>>,
) {
  if (draft.familyId !== "family.custom_http" || !results.length) return draft;
  const surfaceTestModels = { ...draft.surfaceTestModels };
  for (const result of results) {
    const { app } = result;
    if (!hasUpstreamList(result) || !draft.surfaces.some((s) => s.enabled && s.app === app)) continue;
    if (surfaceTestModels[app].trim() || (draft.testApp === app && draft.testModel.trim())) continue;
    const listed = result.models.map((model) => model.upstreamModel);
    const current = bundleProbeModel(draft, app, defaults?.[app]).defaultModel;
    if (current && listed.includes(current.replace(/[@#].+$/, ""))) continue;
    const model = checkModel(draft, app, listed, defaults?.[app]);
    // A missing fixed model cannot be repaired by changing the probe.
    if (model && listed.includes(model.replace(/[@#].+$/, ""))) surfaceTestModels[app] = model;
  }
  return { ...draft, surfaceTestModels };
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
        results: probe === "models" ? results : results.map((item) => {
          const previous = known.find((entry) => entry.app === item.app);
          return previous && hasUpstreamList(previous) ? { ...item, models: previous.models } : item;
        }),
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
  const warnings = state && !state.running ? modelWarnings(draft, state.results) : [];
  return { state, run, reset, warnings };
}

export type DraftCheckControl = ReturnType<typeof useDraftCheck> & {
  fixModel: (app: CoreProviderApp) => void;
};

export type CheckVerdict = "ok" | "unknown" | "failed";

/** An upstream without a model list is no proof that its Key or address is wrong. */
export function checkVerdict(result: ProviderDraftSurfaceCheck, probe: ProviderDraftProbe): CheckVerdict {
  if (result.outcome === "success") return result.upstreamChecked || probe === "request" ? "ok" : "unknown";
  if (result.outcome === "unsupported") return "unknown";
  return probe === "models" && [404, 405, 501].includes(result.statusCode ?? 0) ? "unknown" : "failed";
}
