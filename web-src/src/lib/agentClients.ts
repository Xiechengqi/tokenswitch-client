// Use the same audited public data as the Router. Internal evidence and
// receipts must never be bundled into a Web page.
import catalog from "../../../assets/generated/agent-client-compatibility.json";

/** Usage filter and facet value for logs written without a client family. */
export const UNRECORDED_CLIENT = "unrecorded";

export type ClientCompatibilityStatus = "supported" | "partial" | "known_issue" | "unsupported";
export type ClientVerificationLevel = "fixture_verified" | "replay_verified" | "controlled_verified" | "live_verified";

export interface AgentClientFamilyInfo {
  key: string;
  displayName: string;
  routerAgentKey: string | null;
}

export const PROTOCOL_NAMES = {
  messages: "Messages",
  responses: "Responses",
  chat: "Chat Completions",
  generateContent: "GenerateContent",
};
type Protocol = keyof typeof PROTOCOL_NAMES;

export interface ClientCompatibilityEntry {
  familyId: string;
  providerType: string;
  app: string;
  profileId?: string;
  site?: string;
  minClientVersion?: string;
  protocol: Protocol;
  client: string;
  clientVersion: string;
  status: ClientCompatibilityStatus;
  verificationLevel: ClientVerificationLevel;
  verifiedAt: string;
  publicLimitations: { en: string; zh: string };
  capabilities: string[];
}

export const AGENT_CLIENT_FAMILIES: readonly AgentClientFamilyInfo[] = [
  ...catalog.families.map(({ key, displayName, agentKey }) => ({ key, displayName, routerAgentKey: agentKey })),
  { key: "other", displayName: "Other", routerAgentKey: null },
];

const FAMILY_BY_KEY = new Map(AGENT_CLIENT_FAMILIES.map((family) => [family.key, family]));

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

export interface ClientSurface {
  familyId: string;
  app: string;
  providerType?: string;
  profileId?: string;
  site?: string;
  clientBuild?: string;
  restriction?: "fixed" | "allowlist" | "denylist";
}

function meetsMinimum(version: string | undefined, minimum: string) {
  if (!version || !/^\d+\.\d+\.\d+$/.test(version)) return false;
  const actual = version.split(".").map(Number);
  const required = minimum.split(".").map(Number);
  return (actual[0] - required[0] || actual[1] - required[1] || actual[2] - required[2]) >= 0;
}

export function clientCoverageFor(input: ClientSurface, entries = catalog.entries as readonly ClientCompatibilityEntry[]) {
  const profile = catalog.surfaces.find((s) => s.familyId === input.familyId && s.app === input.app);
  const known =
    !!profile &&
    (!input.profileId || profile.profileId === input.profileId) &&
    (!input.providerType || profile.providerType === input.providerType);
  const reviews = new Map<string, ClientCompatibilityEntry & { history: ClientCompatibilityEntry[] }>();
  const conditional: ClientCompatibilityEntry[] = [];
  // The generator orders reviews by specificity, date and then version.
  if (known)
    for (const review of entries) {
      if (
        review.familyId !== input.familyId ||
        review.app !== input.app ||
        (review.profileId && review.profileId !== profile.profileId)
      )
        continue;
      if (
        (review.site && review.site !== input.site) ||
        (review.minClientVersion && !meetsMinimum(input.clientBuild, review.minClientVersion))
      ) {
        conditional.push(review);
        continue;
      }
      const key = review.client + "/" + review.protocol;
      const current = reviews.get(key);
      if (current) current.history.push(review);
      else reviews.set(key, { ...review, history: [] });
    }
  const candidates = known
    ? catalog.families.flatMap(({ key, protocols }) => {
        const pending = (protocols as Protocol[]).filter(
          (p) => catalog.protocols[p] === input.app && !reviews.has(key + "/" + p),
        );
        return pending.length ? [{ key, protocols: pending }] : [];
      })
    : [];
  return { ...input, known, reviews: [...reviews.values()], candidates, conditional };
}

export type ClientCoverage = ReturnType<typeof clientCoverageFor>;

/** Group only identical evidence on the same interface. Keep differing
 * versions, histories and per-protocol capabilities separate. */
export function groupClientEvidence(coverage: ClientCoverage) {
  const result = new Map<string, { entry: ClientCoverage["reviews"][number]; protocols: Protocol[] }>();
  for (const entry of coverage.reviews) {
    const { protocol, ...evidence } = entry;
    const key = JSON.stringify(evidence);
    const existing = result.get(key);
    if (existing) existing.protocols.push(protocol);
    else result.set(key, { entry, protocols: [protocol] });
  }
  const order = (key: string) => AGENT_CLIENT_FAMILIES.findIndex((family) => family.key === key);
  return [...result.values()].sort((a, b) => order(a.entry.client) - order(b.entry.client));
}

export function clientSummary(coverage: ClientCoverage[]) {
  const rows = coverage.flatMap((item) => item.reviews);
  const clients = new Map<string, "supported" | "partial" | "fixture">();
  for (const row of rows) {
    if (!isUsableClientStatus(row.status)) continue;
    const same = rows.filter((other) => other.client === row.client);
    const status = same
      .filter((review) => isUsableClientStatus(review.status))
      .every((review) => review.verificationLevel === "fixture_verified")
      ? "fixture"
      : same.some((review) => review.status !== "supported")
        ? "partial"
        : "supported";
    clients.set(row.client, status);
  }
  return new Map(
    AGENT_CLIENT_FAMILIES.flatMap(({ key }) => {
      const status = clients.get(key);
      return status ? [[key, status] as const] : [];
    }),
  );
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
export function isCompatibilityReviewDue(entry: { verifiedAt?: string }, nowMs = Date.now()): boolean {
  const verified = entry.verifiedAt ? Date.parse(`${entry.verifiedAt}T00:00:00Z`) : Number.NaN;
  if (Number.isNaN(verified)) return false;
  return Math.floor(nowMs / 86_400_000) * 86_400_000 - verified > COMPATIBILITY_REVIEW_DAYS * 86_400_000;
}

/** Limitation text in the closest contract language. */
export function compatibilityLimitation(entry: ClientCompatibilityEntry, language: string): string {
  return language.toLowerCase().startsWith("zh") ? entry.publicLimitations.zh : entry.publicLimitations.en;
}
