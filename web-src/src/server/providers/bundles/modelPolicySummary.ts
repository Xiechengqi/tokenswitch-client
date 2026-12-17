import type { TFunction } from "i18next";
import type { ProviderBundleView } from "@/lib/api/providers";
import { modelPoliciesForProfile, profileById, type CoreProviderApp } from "@/server/providerRegistry";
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
  if (policy.modelPolicy === "single")
    return [t("providerBundle.modelSingle"), policy.upstreamModel.trim()].filter(Boolean).join(" · ");
  const filter = normalizeRequestFilter(policy.requestFilter);
  if (!filter) return t("providerBundle.allPassthrough");
  return [
    t("providerBundle.filter_" + filter.mode),
    compact ? String(filter.models.length) : filter.models.join(", "),
  ].join(" · ");
}

function summarize(entries: Entry[], global: boolean, t: TFunction) {
  if (!entries.length) return t("providerBundle.surfaceOff");
  const shared = entries.filter((e) => !e.fixed);
  const combine =
    global && shared.length > 0 && new Set(shared.map((e) => modelPolicySignature(e.policy))).size === 1;
  const prefix = t(global ? "providerBundle.modelScopeGlobal" : "providerBundle.modelScopePerApp");
  return [
    prefix,
    combine &&
      [shared.map((e) => APP_LABELS[e.app]).join(" / "), policySummary(shared[0].policy, t, true)].join(" "),
    ...entries
      .filter((e) => !combine || e.fixed)
      .map((e) =>
        [
          APP_LABELS[e.app],
          e.fixed && t("providerBundle.modelProfileFixed"),
          policySummary(e.policy, t, true),
        ]
          .filter(Boolean)
          .join(" "),
      ),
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
        fixed: modelPoliciesForSurface(s).length === 1,
        policy: effectiveSurfacePolicy(draft, s),
      })),
    draft.modelPolicyScope === "global",
    t,
  );
}

export function savedModelSummary(bundle: ProviderBundleView, t: TFunction) {
  const entries: Entry[] = [];
  for (const app of bundle.enabledApps) {
    const resource = bundle.surfaces[app];
    const policy = resource?.runtime?.modelPolicy;
    if (!policy) continue;
    const profile = resource.profileId && profileById(resource.profileId);
    entries.push({
      app,
      fixed: !!profile && modelPoliciesForProfile(profile).length === 1,
      policy:
        policy.mode === "single"
          ? { modelPolicy: "single", upstreamModel: policy.upstreamModel }
          : { modelPolicy: "passthrough", upstreamModel: "", requestFilter: policy.requestFilter },
    });
  }
  const groups = new Map<string, Entry[]>();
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
      if (
        modelPolicySignature(prev) !== modelPolicySignature(next) &&
        (prev.modelPolicy !== next.modelPolicy ||
          normalizeRequestFilter(prev.requestFilter)?.mode !==
            normalizeRequestFilter(next.requestFilter)?.mode)
      ) {
        changes.push(
          [APP_LABELS[surface.app], policySummary(prev, t, true), "→", policySummary(next, t, true)].join(
            " ",
          ),
        );
      }
    }
  }
  return changes;
}
