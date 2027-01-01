import type { ResolveShareService } from "@/server/providers/bundles/ProviderBundlesPage";
import { currentGrantTokens } from "@/components/providers/ShareUserGrantsEditor";
import { shareApi, type ShareRecord, type ShareUserGrant, type ShareUserPolicy } from "@/lib/api/share";
import { GrantReviewCancelled } from "@/lib/grant-capability-preview";
import { isUnlimitedTokenLimit, shareLimitStatus } from "@/utils/shareUtils";
import { saveSearch } from "@/lib/webSearchGrant";
import { isValidShareEmail } from "@/utils/shareFormUtils";

type Access = {
  share: ShareRecord;
  name: string;
  grant: ShareUserGrant;
  used?: number;
  expiry?: number;
  problems: string[];
};

export type Person = {
  email: string;
  market: boolean;
  items: Access[];
  used?: number;
  expiry?: number;
};

// Use the list's names even when the save receipt lacks local account details.
export function personServiceNames(shares: ShareRecord[], resolveService?: ResolveShareService) {
  const nameCounts = new Map<string, number>();
  const labelCounts = new Map<string, number>();
  const rows = shares.map(share => {
    const service = resolveService?.(share);
    const name = service?.bundle.name || share.name;
    const detail = service?.account?.trim() || share.subdomain;
    const label = detail ? name + " · " + detail : name;
    nameCounts.set(name, (nameCounts.get(name) ?? 0) + 1);
    labelCounts.set(label, (labelCounts.get(label) ?? 0) + 1);
    return { share, name, label };
  });
  const labels = new Map<string, string>();
  for (const { share, name, label } of rows) {
    if (nameCounts.get(name) === 1) labels.set(share.id, name);
    else if (labelCounts.get(label)! > 1 && share.subdomain) labels.set(share.id, name + " · " + share.subdomain);
    else labels.set(share.id, label);
  }
  return (share: ShareRecord) => labels.get(share.id) ?? share.name;
}

export function peopleByEmail(shares: ShareRecord[], nameOf = (share: ShareRecord) => share.name) {
  const manual = new Map<string, Person>();
  const rentals = new Map<string, Person>();
  const now = Date.now();
  for (const share of shares) {
    const limits = shareLimitStatus(share, now);
    const name = nameOf(share);
    for (const grant of Object.values(share.userGrants)) {
      const email = grant.email.trim().toLowerCase();
      if (grant.active === false || grant.role !== "shareto" || grant.manager === "owner" ||
          email === share.ownerEmail.trim().toLowerCase() || !isValidShareEmail(email) || email === "token@localhost") continue;
      const market = grant.manager === "routerShareMarket";
      const group = market ? rentals : manual;
      const person: Person = group.get(email) ?? { email, market, items: [] };
      const used = grant.usageQuota || grant.usage ? currentGrantTokens(grant) : undefined;
      const end = Math.min(grant.policy.expiresAt ?? Infinity, Number.isFinite(limits.expiry) ? limits.expiry : Infinity);
      const expiry = Number.isFinite(end) ? end : undefined;
      const problems: string[] = [];
      if (limits.expired || end <= now) problems.push("expired");
      if (limits.exhausted || (grant.policy.tokenLimit != null && !isUnlimitedTokenLimit(grant.policy.tokenLimit) &&
          used != null && used >= grant.policy.tokenLimit)) problems.push("exhausted");
      if (grant.pendingValueQuota?.retainAccess === false) problems.push("scheduled");
      if (share.ownerOnly && !market) problems.push("ownerOnly");
      if (share.status === "paused") problems.push("paused");
      person.items.push({ share, name, grant, used, expiry, problems });
      if (used != null) person.used = (person.used ?? 0) + used;
      if (expiry != null) person.expiry = Math.min(person.expiry ?? Infinity, expiry);
      group.set(email, person);
    }
  }
  return [manual, rentals].flatMap(group => [...group.values()].sort((a, b) => a.email.localeCompare(b.email)));
}

export function matchesPerson(person: Person, search: string) {
  const query = search.trim().toLowerCase();
  return person.email.includes(query) || person.items.some(item => item.name.toLowerCase().includes(query));
}

export type ChangeResult = { share: ShareRecord; problem?: string };

function failure(error: unknown) {
  const { code, status } = (error ?? {}) as { code?: string; status?: number };
  if (code === "tokenswitch_share_user_grant_revision_conflict" || code === "tokenswitch_share_revision_conflict") return "conflict";
  if (code === "tokenswitch_share_market_grant_read_only") return "managed";
  if (status === 404) return "missing";
  if (status === 403 || status === 401) return "denied";
  if (status === 400 || status === 422 || status === 409) return "check";
  return "failed";
}

export async function updatePerson(share: ShareRecord, email: string, policy: ShareUserPolicy | null, searchBundle?: string): Promise<ChangeResult> {
  if (searchBundle && policy) {
    try {
      if (share.userGrants[email]?.active || !share.grantCapabilityPolicy) return { share, problem: "conflict" };
      const saved = await saveSearch(searchBundle, share, { email, active: true, role: "shareto", manager: "manual", policy }, true);
      return { share: saved };
    } catch (error) {
      if (error instanceof GrantReviewCancelled) return { share, problem: "cancelled" };
      // A new revision needs a new review. Never fall back to an unreviewed edit.
      return { share, problem: failure(error) };
    }
  }
  const save = (current: ShareRecord) => shareApi.updateUsers({
    shareId: current.id,
    edits: { [email]: { expectedRevision: current.userGrants[email]?.revision ?? 0, policy } },
  });
  try {
    return { share: await save(share) };
  } catch (error) {
    const problem = failure(error);
    if (problem !== "conflict") return { share, problem };
    try {
      const latest = await shareApi.getDetail(share.id);
      if (!latest || latest.id !== share.id) return { share, problem: "missing" };
      const grant = latest.userGrants[email];
      // Never turn an addition into an overwrite, or a removal into a rental edit.
      if (grant?.active && (policy || grant.manager === "routerShareMarket" || grant.role !== "shareto")) {
        return { share: latest, problem };
      }
      if (!policy && !grant?.active) return { share: latest };
      if (!policy && latest.freeAccess && !share.freeAccess) return { share: latest, problem };
      return { share: await save(latest) };
    } catch (retryError) {
      return { share, problem: failure(retryError) };
    }
  }
}
