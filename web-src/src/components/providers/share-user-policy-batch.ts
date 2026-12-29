import type { ShareTokenPeriod, ShareUserGrant, ShareUserGrantMap, ShareUserPolicy } from "@/lib/api/share";
import { stageGrantPolicy } from "@/utils/shareFormUtils";

export type ShareUserPolicyBatchPatch = {
  allowedOperations?: { value?: ShareUserPolicy["allowedOperations"] };
  parallelLimit?: { value?: number };
  tokenLimit?: {
    value?: number;
    valueQuota?: ShareUserPolicy["valueQuota"];
    period: ShareTokenPeriod;
    periodAnchorAtMs?: number;
  };
  expiresAt?: { value?: number };
};

/** What a batch asks for one grant, starting from its waiting USD policy when there is one. */
export function patchedSharePolicy(grant: ShareUserGrant, patch: ShareUserPolicyBatchPatch): ShareUserPolicy {
  const policy = { ...(grant.pendingValueQuota?.policy ?? grant.policy) };
  if (patch.allowedOperations) policy.allowedOperations = patch.allowedOperations.value;
  if (patch.parallelLimit) {
    policy.parallelLimit = patch.parallelLimit.value;
  }
  if (patch.tokenLimit) {
    policy.tokenLimit = patch.tokenLimit.value;
    if (patch.tokenLimit.valueQuota) policy.valueQuota = patch.tokenLimit.valueQuota;
    else delete policy.valueQuota;
    policy.tokenPeriod = patch.tokenLimit.period;
    policy.tokenPeriodAnchorAtMs = patch.tokenLimit.periodAnchorAtMs;
  }
  if (patch.expiresAt) {
    policy.expiresAt = patch.expiresAt.value;
  }
  return policy;
}

export function applyShareUserPolicyBatch(
  value: ShareUserGrantMap,
  selectedEmails: ReadonlySet<string>,
  patch: ShareUserPolicyBatchPatch,
): ShareUserGrantMap {
  const normalizedEmails = new Set(
    Array.from(selectedEmails, (email) => email.trim().toLowerCase()).filter(
      Boolean,
    ),
  );
  const updated: ShareUserGrantMap = { ...value };

  for (const [key, grant] of Object.entries(value)) {
    const email = grant.email.trim().toLowerCase();
    // Unreadable USD fields cannot be rebuilt into a policy safely.
    if (!normalizedEmails.has(email) || grant.valueQuotaMalformed) continue;
    updated[key] = stageGrantPolicy(grant, patchedSharePolicy(grant, patch));
  }

  return updated;
}

export const DEFAULT_USER_PARALLEL_LIMIT = 10;

export type UserParallelDraft = {
  input: string;
  unlimited: boolean;
  lastValidInput: string;
};

export function userParallelDraft(limit?: number, unlimited = limit == null): UserParallelDraft {
  const input = limit == null ? "" : String(limit);
  return { input, unlimited, lastValidInput: input };
}

export function parseUserParallelLimit(draft: UserParallelDraft): number | undefined {
  if (draft.unlimited) return undefined;
  const input = draft.input.trim();
  if (!input) return DEFAULT_USER_PARALLEL_LIMIT;
  const limit = Number(input);
  // Invalid input must stay distinct from an intentional missing limit.
  return /^[0-9]+$/.test(input) && limit >= 1 && limit <= 0xffffffff ? limit : NaN;
}

/**
 * The Share total, when this user's own limit is above it and so never applies.
 * Both limits count at once and the lower one decides.
 */
export function shareParallelCeiling(draft: UserParallelDraft, shareLimit?: number): number | undefined {
  if (!shareLimit) return undefined;
  const limit = parseUserParallelLimit(draft);
  return limit === undefined || limit > shareLimit ? shareLimit : undefined;
}

export function updateUserParallelInput(draft: UserParallelDraft, input: string): UserParallelDraft {
  const updated = { ...draft, input };
  return Number.isNaN(parseUserParallelLimit(updated)) ? updated : { ...updated, lastValidInput: input };
}

export function toggleUserParallelUnlimited(draft: UserParallelDraft, unlimited: boolean): UserParallelDraft {
  return { ...draft, unlimited, input: draft.lastValidInput };
}
