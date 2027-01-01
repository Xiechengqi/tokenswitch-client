import type { TFunction } from "i18next";
import type { ProviderBundleView, ProviderRuntimePlan } from "@/lib/api/providers";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { APP_LABELS } from "./bundleApps";
import {
  effectiveSurfacePolicy,
  modelPoliciesForSurface,
  normalizeRequestFilter,
  modelPolicySignature,
  type BundleSurfaceEditorDraft,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";

type Policy = Pick<BundleSurfaceEditorDraft, "modelPolicy" | "upstreamModel" | "requestFilter">;
type Entry = { app: CoreProviderApp; fixed: boolean; policy: Policy };

export function policySummary(policy: Policy, t: TFunction, compact = false) {
  if (policy.modelPolicy === "single") {
    const model = policy.upstreamModel.trim();
    return model ? t("providerBundle.modelSummarySingle", { model }) : t("providerBundle.modelSingle");
  }
  const filter = normalizeRequestFilter(policy.requestFilter);
  if (!filter) return policy.requestFilter
    ? t("providerBundle.filter_" + policy.requestFilter.mode)
    : t("providerBundle.allPassthrough");
  const label = t("providerBundle.summary_" + filter.mode, { count: filter.models.length });
  return compact ? label : [label, filter.models.join(", ")].join(" · ");
}

function runtimePolicy(policy: ProviderRuntimePlan["modelPolicy"]): Policy {
  return policy.mode === "single"
    ? { modelPolicy: "single", upstreamModel: policy.upstreamModel }
    : { modelPolicy: "passthrough", upstreamModel: "", requestFilter: normalizeRequestFilter(policy.requestFilter) };
}

export function runtimeModelSummary(policy: ProviderRuntimePlan["modelPolicy"], t: TFunction) {
  return policySummary(runtimePolicy(policy), t, true);
}

function summarize(entries: Entry[], global: boolean, t: TFunction) {
  if (!entries.length) return t("providerBundle.surfaceOff");
  const shared = entries.filter((e) => !e.fixed);
  const combine =
    global && shared.length > 0 && new Set(shared.map((e) => modelPolicySignature(e.policy))).size === 1;
  return [
    combine &&
      [shared.map((e) => APP_LABELS[e.app]).join(" / "), policySummary(shared[0].policy, t, true)].join(" "),
    ...entries
      .filter((e) => !combine || e.fixed)
      .map((e) => APP_LABELS[e.app] + " " + policySummary(e.policy, t, true)),
  ]
    .filter(Boolean)
    .join(" · ");
}

export function draftModelSummary(draft: ProviderBundleEditorDraft, t: TFunction) {
  return summarize(
    draft.surfaces
      .filter((s) => s.enabled)
      .map((s) => ({
        app: s.app,
        fixed: !modelPoliciesForSurface(s).includes("passthrough"),
        policy: effectiveSurfacePolicy(draft, s),
      })),
    draft.modelPolicyScope === "global",
    t,
  );
}

export function savedModelSummary(bundle: ProviderBundleView, t: TFunction) {
  const entries = bundle.enabledApps.flatMap((app) => {
    const policy = bundle.surfaces[app]?.runtime?.modelPolicy;
    return policy ? [{ app, policy: runtimePolicy(policy) }] : [];
  });
  const groups = new Map<string, typeof entries>();
  for (const entry of entries) {
    const signature = modelPolicySignature(entry.policy);
    const group = groups.get(signature) ?? [];
    group.push(entry);
    groups.set(signature, group);
  }
  return [...groups.values()]
    .map((group) => {
      const policy = group[0].policy;
      const apps = group.map((entry) => APP_LABELS[entry.app]).join(" / ");
      return policy.modelPolicy === "single" && policy.upstreamModel
        ? apps + " → " + policy.upstreamModel
        : apps + " · " + policySummary(policy, t, true);
    })
    .join(" · ");
}

export function providerChangeWarnings(
  before: ProviderBundleEditorDraft,
  after: ProviderBundleEditorDraft,
  t: TFunction,
) {
  const changes: string[] = [];
  if (before.accountId !== after.accountId || before.accountGeneration !== after.accountGeneration)
    changes.push(t("providerEdit.accountChanged"));
  const secretChanged =
    Object.values(after.secrets).some((secret) => secret.value || secret.clear) ||
    after.surfaces.some(
      (s) =>
        s.secret.value || s.secret.clear || s.headers.some((h) => h.configured && (h.removed || h.value)),
    );
  if (secretChanged) changes.push(t("providerEdit.secretChanged"));
  for (const surface of before.surfaces.filter((s) => s.enabled)) {
    const current = after.surfaces.find((s) => s.app === surface.app);
    if (!current?.enabled) changes.push(t("providerEdit.disabledApp", { app: APP_LABELS[surface.app] }));
    else {
      const prev = effectiveSurfacePolicy(before, surface),
        next = effectiveSurfacePolicy(after, current);
      if (modelPolicySignature(prev) === modelPolicySignature(next)) continue;
      if (next.modelPolicy === "single" && !next.upstreamModel.trim()) continue;
      if (next.modelPolicy === "passthrough" && next.requestFilter && !normalizeRequestFilter(next.requestFilter))
        continue;
      const compact = policySummary(prev, t, true) !== policySummary(next, t, true);
      changes.push(t("providerBundle.mergeChange", {
        app: APP_LABELS[surface.app],
        before: policySummary(prev, t, compact),
        after: policySummary(next, t, compact),
      }));
    }
  }
  return changes;
}
