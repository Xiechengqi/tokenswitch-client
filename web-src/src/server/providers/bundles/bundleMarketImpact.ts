import type { ShareRecord } from "@/lib/api/share";
import type { CoreProviderApp } from "@/server/providerRegistry";
import { PERMANENT_EXPIRES_AT } from "@/utils/shareUtils";
import type { prepareBundleShare } from "./bundleShare";
import {
  effectiveSurfacePolicy,
  normalizeRequestFilter,
  toProviderBundleWriteDraft,
  type DraftRequestModelFilter,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";
import { serviceScope, sharedCarrier } from "./customConnection";

export type SoldShare = Pick<ShareRecord, "app" | "marketSale" | "wholeRental">;

export type BundleMarketImpact =
  | { kind: "limit"; limit: number; used: number }
  | { kind: "expiry"; at: string }
  | { kind: "fixed"; app: CoreProviderApp; before?: string; after: string }
  | { kind: "filter" | "disabled"; app: CoreProviderApp }
  | { kind: "upstream" | "metered" };

// Only the standalone Share editor owns these settings. Embedded review is model-only.
export function bundleShareImpacts(
  share: Pick<ShareRecord, "marketSale" | "tokensUsed" | "status"> | undefined,
  enabled: boolean,
  { baseline, tokenLimit, expiry }: Pick<ReturnType<typeof prepareBundleShare>, "baseline" | "tokenLimit" | "expiry">,
): BundleMarketImpact[] {
  const impacts: BundleMarketImpact[] = [];
  if (!enabled || !baseline || !share?.marketSale?.affectedBuyers) return impacts;
  // An expired or exhausted Share is already down for buyers; saving can only bring it back.
  if (share.status !== "active" && share.status !== "paused") return impacts;
  if (tokenLimit > 0 && (!baseline.tokenLimit || tokenLimit < Number(baseline.tokenLimit))) {
    impacts.push({ kind: "limit", limit: tokenLimit, used: share.tokensUsed });
  }
  if (expiry !== PERMANENT_EXPIRES_AT &&
      (baseline.expiry === "permanent" || Date.parse(expiry) < Date.parse(baseline.expiresAt!))) {
    impacts.push({ kind: "expiry", at: expiry });
  }
  return impacts;
}

function blocksMore(previous?: DraftRequestModelFilter, current?: DraftRequestModelFilter) {
  const before = normalizeRequestFilter(previous);
  const after = normalizeRequestFilter(current);
  if (!after) return false;
  if (!before) return true;
  if (before.mode === "allowlist") {
    return before.models.some((id) => after.models.includes(id) === (after.mode === "denylist"));
  }
  // A finite allowlist cannot guarantee access to all previously unlisted IDs.
  return after.mode === "allowlist" || after.models.some((id) => !before.models.includes(id));
}

/** Compare the saved editor snapshot with what this save will actually send. */
export function bundleMarketImpacts(
  saved: ProviderBundleEditorDraft,
  draft: ProviderBundleEditorDraft,
  share?: SoldShare,
  closing: CoreProviderApp[] = [],
): BundleMarketImpact[] {
  const impacts: BundleMarketImpact[] = [];
  const sale = share?.marketSale;
  if (!sale || (!sale.affectedBuyers && sale.token.status === "unlisted")) return impacts;

  const before = toProviderBundleWriteDraft(saved);
  const after = toProviderBundleWriteDraft(draft);
  const upstreamChanged = before.familyId !== after.familyId ||
    before.managedAccount?.accountId !== after.managedAccount?.accountId ||
    before.surfaces.some((old) => {
      const next = after.surfaces.find((s) => s.app === old.app);
      return old.enabled && next?.enabled &&
        serviceScope(old.endpoint ?? "", old.customBinding?.upstreamProtocol) !==
          serviceScope(next.endpoint ?? "", next.customBinding?.upstreamProtocol);
    });

  if (sale.affectedBuyers) {
    for (const surface of saved.surfaces) {
      if (!surface.enabled) continue;
      const { app } = surface;
      const current = draft.surfaces.find((s) => s.app === app);
      // Closing a Share interface leaves the Provider and its credentials intact.
      if (!current?.enabled || closing.includes(app)) {
        impacts.push({ kind: "disabled", app });
        continue;
      }
      // Buyers can leave over the models of the main App only.
      if (share.app && app !== share.app) continue;
      const prev = effectiveSurfacePolicy(saved, surface);
      const next = effectiveSurfacePolicy(draft, current);
      if (next.modelPolicy === "single") {
        const before = prev.modelPolicy === "single" ? prev.upstreamModel.trim() : undefined;
        const after = next.upstreamModel.trim();
        if (after && before !== after) impacts.push({ kind: "fixed", app, before, after });
      } else if (blocksMore(prev.modelPolicy === "passthrough" ? prev.requestFilter : undefined, next.requestFilter)) {
        // A fixed model accepts any requested name, so a filter added with the switch blocks more.
        impacts.push({ kind: "filter", app });
      }
    }
    if (upstreamChanged) impacts.push({ kind: "upstream" });
  }

  if (sale.token.status !== "unlisted") {
    // Metered consent is tied to the credential source, including custom headers.
    const credentials = [after, ...after.surfaces.filter((s) => s.enabled)];
    if (upstreamChanged || (draft.shared && sharedCarrier(saved) !== sharedCarrier(draft)) ||
        credentials.some((item) => Object.values(item.credentialPatches ?? {}).some((p) => p.action !== "keep"))) {
      impacts.push({ kind: "metered" });
    }
  }
  return impacts;
}
