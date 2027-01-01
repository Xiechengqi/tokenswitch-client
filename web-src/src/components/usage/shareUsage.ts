import type { ShareUsage, UsageMetrics } from "@/types/usage";

// Only additive fields belong in the totals. Rates are derived after grouping.
const counters = ["requestCount", "processedTokens", "successCount", "serviceFailureCount",
  "unknownFailureCount", "missingUsageOnSuccessCount"] as const;
type Totals = Pick<UsageMetrics, typeof counters[number] | "lastRequestAtMs">;
type User = { userEmail: string; metrics: Totals };
type Person = User & { shares: { share: ShareUsage; metrics: Totals }[] };

function empty(): Totals {
  return { requestCount: 0, processedTokens: 0, successCount: 0, serviceFailureCount: 0,
    unknownFailureCount: 0, missingUsageOnSuccessCount: 0 };
}

function add(total: Totals, metrics: Totals) {
  for (const key of counters) total[key] += metrics[key] ?? 0;
  total.lastRequestAtMs = Math.max(total.lastRequestAtMs ?? 0, metrics.lastRequestAtMs ?? 0);
}

function byTokens(a: User, b: User) {
  return b.metrics.processedTokens - a.metrics.processedTokens || b.metrics.requestCount - a.metrics.requestCount;
}

export function groupShareUsage(rows: ShareUsage[]) {
  const people = new Map<string, Person>();
  const shares = rows.map(share => {
    const users = new Map<string, User>();
    const remainder = empty();
    for (const key of counters) remainder[key] = share.metrics[key] ?? 0;
    for (const { userEmail, metrics } of share.users) {
      const key = userEmail.trim().toLowerCase();
      if (!key) continue;
      const user = users.get(key) ?? { userEmail, metrics: empty() };
      add(user.metrics, metrics);
      users.set(key, user);
      for (const field of counters) remainder[field] -= metrics[field] ?? 0;
    }
    if (remainder.requestCount > 0 || remainder.processedTokens > 0) {
      users.set("", { userEmail: "", metrics: remainder });
    }
    for (const [key, { userEmail, metrics }] of users) {
      let person = people.get(key);
      if (!person) {
        person = { userEmail, metrics: empty(), shares: [] };
        people.set(key, person);
      }
      add(person.metrics, metrics);
      person.shares.push({ share, metrics });
    }
    return { share, users: [...users.values()].sort(byTokens) };
  });
  return { shares, people: [...people.values()].sort(byTokens) };
}

export type ShareReport = ReturnType<typeof groupShareUsage> & { isLoading: boolean; isError: boolean };

export function usageRanking(report: ShareReport, total: UsageMetrics) {
  if (report.isLoading || report.isError || !report.shares.some(({ share }) => share.metrics.requestCount > 0)) return [];
  // Both endpoints include internal tokens, but only count inference requests.
  // The overview also covers traffic outside shares. Never assign it to the owner.
  const rows: User[] = report.people.filter(person => person.userEmail);
  const rest = empty();
  rest.requestCount = total.requestCount;
  rest.processedTokens = total.processedTokens;
  for (const { metrics } of rows) {
    rest.requestCount -= metrics.requestCount;
    rest.processedTokens -= metrics.processedTokens;
  }
  // Independent refreshes can briefly put the shares ahead of the overview.
  if (rest.requestCount < 0 || rest.processedTokens < 0) return [];
  if (rest.requestCount || rest.processedTokens) rows.push({ userEmail: "", metrics: rest });
  return rows.sort(byTokens);
}
