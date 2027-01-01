import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { ShareRecord } from "@/lib/api/share";
import { GrantReviewCancelled } from "@/lib/grant-capability-preview";
import { shareKeys } from "@/lib/query/share";
import { usageKeys } from "@/lib/query/usage";
import { previewSearch, saveSearch, SearchSyncUnconfirmed } from "@/lib/webSearchGrant";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { useCurrentLogin } from "./providers/shareValueHooks";

type SearchRow = Awaited<ReturnType<typeof previewSearch>>;
type Result = { key: string; row?: SearchRow; error?: string };

export function useConnectionSearch(share: ShareRecord, email: string | undefined, bundleId: string | undefined, bundleRevision?: number) {
  const client = useQueryClient();
  const { role, commands } = useWorkspaceScope();
  const login = useCurrentLogin();
  const identity = JSON.stringify([login, share.id, share.subdomain, email, bundleId, bundleRevision]);
  const [receipt, setReceipt] = useState<{
    identity: string; sessionRevision: number; share: ShareRecord; enabled: boolean; app?: string; recheck?: boolean;
  }>();
  // Our confirmed grant-only writes leave the connection details unchanged.
  // Keep the original session across list refreshes, but never past our last receipt.
  const saved = receipt?.identity === identity && share.configRevision >= receipt.sessionRevision &&
    share.configRevision <= receipt.share.configRevision ? receipt : undefined;
  const sessionRevision = saved?.sessionRevision ?? share.configRevision;
  const current = saved?.share ?? share;
  const grant = email && current.userGrants?.[email];
  const editable = role !== "tenant" && !!bundleId && (!commands || commands.has("save_provider_bundle_share"));
  const key = current.grantCapabilityPolicy && grant && grant.active && !grant.valueQuotaMalformed &&
    grant.manager !== "routerShareMarket" && !grant.role.startsWith("token_market") &&
    (grant.policy.expiresAt == null || grant.policy.expiresAt > Date.now()) &&
    (!share.routerSync || share.routerSync.status === "synced")
    ? JSON.stringify([identity, current.configRevision, grant.revision]) : undefined;
  const [response, setResponse] = useState<Result>();
  const [saving, setSaving] = useState(false);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!key || !email || (saved && !saved.recheck)) return;
    const controller = new AbortController();
    void previewSearch(current, email, controller.signal).then(row => {
      if (!controller.signal.aborted) setResponse({ key, row });
    }).catch(() => {
      if (!controller.signal.aborted) setResponse({ key, error: "share.grantMedia.unavailable" });
    });
    return () => controller.abort();
  }, [key, email, retry, saved]);

  const result = response?.key === key ? response : undefined;
  const row = result?.row;
  function forApp(app?: string) {
    const supported = !!app && !!row?.availableApps?.includes(app) &&
      (!grant || !grant.policy.valueQuota || (row.usdAvailable !== false &&
        !row.codexBilling?.some(b => b.app === app && b.status !== "ready")));
    const enabled = supported && !result?.error && !!row?.selected && !row.needsReconfirm;
    const tokens = grant && !grant.policy.valueQuota && (current.tokenLimit >= 0 || grant.policy.tokenLimit != null);
    async function change() {
      if (!key || result?.error || !editable || !bundleId || !grant || !supported || !row || saving) return;
      setSaving(true);
      try {
        const updated = await saveSearch(bundleId, current, grant, !enabled, row.needsReconfirm);
        setReceipt({ identity, sessionRevision, share: updated, enabled: !enabled, app });
        setResponse({ key: JSON.stringify([identity, updated.configRevision, updated.userGrants[grant.email]?.revision]),
          row: { ...row, selected: !enabled, needsReconfirm: false } });
        void client.invalidateQueries({ queryKey: shareKeys.list() });
        void client.invalidateQueries({ queryKey: shareKeys.detail(share.id) });
        void client.invalidateQueries({ queryKey: [...usageKeys.home, "owner", "overview"] });
      } catch (error) {
        if (error instanceof GrantReviewCancelled) return;
        const conflict = (error as { status?: number })?.status === 409;
        setResponse({ key, row, error: error instanceof SearchSyncUnconfirmed ? "connection.wait"
          : conflict ? "connection.searchConflict" : "connection.searchFailed" });
        void client.invalidateQueries({ queryKey: shareKeys.list() });
      } finally {
        setSaving(false);
      }
    }
    return { enabled, visible: editable && supported, tokens, change, saving, error: editable && result?.error,
      retry: () => { setReceipt(prev => prev && { ...prev, recheck: true }); setResponse(undefined); setRetry(value => value + 1); },
      hint: !result?.error && !saved?.recheck && app === "codex" && saved?.app === app && supported && (saved.enabled ? "connection.searchRemove" : "connection.searchAdd") };
  }

  return { sessionRevision, forApp };
}
