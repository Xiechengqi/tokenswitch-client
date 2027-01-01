import type { ShareRecord, ShareUserGrant } from "./api/share";
import { shareApi } from "./api/share";
import { readWebSessionToken } from "./runtime";
import { createBundleShareDraft, saveBundleShare } from "@/server/providers/bundles/bundleShare";

export const WEB_SEARCH = "tool.web_search";

export async function previewSearch(share: ShareRecord, email: string, signal: AbortSignal) {
  const preview = await shareApi.previewGrantCapabilities(share.id, {
    expectedConfigRevision: share.configRevision, subject: email, grantCapabilityEdits: {},
  }, signal);
  if (!preview.ready || preview.unavailable) throw Error("CAPABILITY_STATE_CHANGED");
  return preview.rows.find(row => row.operation === WEB_SEARCH && row.available);
}

export class SearchSyncUnconfirmed extends Error {}

export async function saveSearch(bundleId: string, share: ShareRecord, grant: ShareUserGrant, enabled: boolean, reconfirm = false) {
  const { email, policy } = grant;
  const draft = createBundleShareDraft(share);
  const operations = (policy.allowedOperations ?? []).filter(operation => operation !== WEB_SEARCH);
  draft.userGrants[email] = {
    ...grant, policy: { ...policy, allowedOperations: enabled ? [...operations, WEB_SEARCH] : operations },
    reconfirmOperations: reconfirm ? [WEB_SEARCH] : undefined,
  };
  const saved = await saveBundleShare(bundleId, draft, share, {
    session: readWebSessionToken(), providerRevision: 0, attempt: { current: undefined },
  });
  if (saved?.routerSync?.status !== "synced") throw new SearchSyncUnconfirmed();
  return saved;
}
