// Agent client registry and reviewed compatibility, read from the contracts the
// Server audits (`scripts/audit/audit-provider-client-compatibility.mjs`).
// Client identity is self-reported by request headers and is observation only.
import agentClientsSnapshot from "../../../assets/contract/agent-clients.json";
import compatibilitySnapshot from "../../../assets/contract/provider-client-compatibility.json";

/** Usage filter and facet value for logs written without a client family. */
export const UNRECORDED_CLIENT = "unrecorded";

export type ClientCompatibilityStatus = "supported" | "partial" | "known_issue" | "unsupported";
export type ClientVerificationLevel =
  | "fixture_verified"
  | "replay_verified"
  | "controlled_verified"
  | "live_verified";

export interface AgentClientFamilyInfo {
  key: string;
  displayName: string;
  routerAgentKey: string | null;
}

export interface ClientCompatibilityEntry {
  providerType: string;
  surface: string;
  client: string;
  clientVersion: string;
  status: ClientCompatibilityStatus;
  verificationLevel: ClientVerificationLevel;
  verifiedAt?: string;
  limitations: { en: string; zh: string };
}

export const AGENT_CLIENT_FAMILIES: readonly AgentClientFamilyInfo[] =
  agentClientsSnapshot.families.map(({ key, displayName, routerAgentKey }) => ({
    key,
    displayName,
    routerAgentKey: routerAgentKey ?? null,
  }));

const FAMILY_BY_KEY = new Map(AGENT_CLIENT_FAMILIES.map((family) => [family.key, family]));

const COMPATIBILITY_ENTRIES =
  compatibilitySnapshot.entries as readonly ClientCompatibilityEntry[];

/**
 * Product name for a family key. Unknown keys (written by a newer Server) are
 * shown as stored; `unrecorded` and `other` are left to the caller's i18n.
 */
export function agentClientDisplayName(key: string): string {
  return FAMILY_BY_KEY.get(key)?.displayName ?? key;
}

/** `Codex 0.175.0`, or just the family name when no version was recorded. */
export function agentClientLabel(
  family: string | null | undefined,
  version: string | null | undefined,
  names: { unrecorded: string; other: string },
): string {
  if (!family || family === UNRECORDED_CLIENT) return names.unrecorded;
  const name = family === "other" ? names.other : agentClientDisplayName(family);
  return version ? `${name} ${version}` : name;
}

/** Reviewed entries for one Provider type, in contract order. */
export function clientCompatibilityFor(providerType: string | undefined): ClientCompatibilityEntry[] {
  if (!providerType) return [];
  return COMPATIBILITY_ENTRIES.filter((entry) => entry.providerType === providerType);
}

/** Statuses a user can rely on; the others appear only in the full detail. */
export function isUsableClientStatus(status: ClientCompatibilityStatus): boolean {
  return status === "supported" || status === "partial";
}

/** Days after `verifiedAt` when an entry is shown as due for re-verification. */
export const COMPATIBILITY_REVIEW_DAYS = 60;

/**
 * Whether an entry is due for re-verification. Computed at display time so
 * the contract audit never turns red merely because a date passed.
 */
export function isCompatibilityReviewDue(entry: ClientCompatibilityEntry, nowMs = Date.now()): boolean {
  const verified = entry.verifiedAt ? Date.parse(`${entry.verifiedAt}T00:00:00Z`) : Number.NaN;
  if (Number.isNaN(verified)) return false;
  return nowMs - verified > COMPATIBILITY_REVIEW_DAYS * 86_400_000;
}

/** Limitation text in the closest contract language. */
export function compatibilityLimitation(entry: ClientCompatibilityEntry, language: string): string {
  return language.toLowerCase().startsWith("zh") ? entry.limitations.zh : entry.limitations.en;
}
