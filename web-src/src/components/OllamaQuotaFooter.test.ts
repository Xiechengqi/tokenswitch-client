import type { TFunction } from "i18next";
import { describe, expect, it } from "vitest";

import type { OllamaCloudSnapshot } from "@/lib/api/providers";
import {
  formatOllamaCloudModels,
  formatOllamaCloudSummary,
} from "./OllamaQuotaFooter";

const translations: Record<string, string> = {
  "provider.ollama.session": "Session",
  "provider.ollama.weekly": "Weekly",
  "provider.ollama.cost": "Activity ${{value}}",
  "provider.ollama.window": "{{name}} {{value}}% remaining · {{reset}}",
  "provider.ollama.resets": "Resets {{value}}",
  "provider.ollama.included":
    "Included {{balance}} / {{allowance}} · {{reset}}",
  "provider.ollama.purchased": "Purchased {{value}}",
  "provider.ollama.requests": "{{range}} · {{count}} requests",
  "provider.ollama.historyCost": "Usage {{value}}",
  "provider.ollama.modelsMore": "+{{count}} more",
};
const t = ((key: string, options?: Record<string, unknown>) => {
  let value = translations[key] ?? key;
  for (const [name, replacement] of Object.entries(options ?? {})) {
    value = value.replace(`{{${name}}}`, String(replacement));
  }
  return value;
}) as TFunction;

const observed = Date.UTC(2026, 8, 30);

function snapshot(): OllamaCloudSnapshot {
  return {
    providerKey: { app: "codex", providerId: "ollama" },
    providerRevision: 1,
    credentialSourceKey: { app: "codex", providerId: "ollama" },
    credentialGeneration: 2,
    source: "live",
    status: "complete",
    account: {
      state: "available",
      observedAtMs: observed,
      data: {
        id: "account-1",
        email: "owner@example.com",
        name: "owner",
        plan: "free",
      },
    },
    usage: {
      state: "available",
      observedAtMs: observed,
      data: {
        limits: [
          {
            kind: "session",
            utilization: 0,
            models: [{ name: "gpt-oss:120b", requestCount: 1 }],
            modelsTruncated: false,
          },
          {
            kind: "weekly",
            utilization: 0,
            models: [{ name: "gpt-oss:120b", requestCount: 6 }],
            modelsTruncated: false,
          },
        ],
        activity: { cost: "0.00000", models: [], modelsTruncated: false },
      },
    },
  };
}

describe("Ollama quota formatting", () => {
  it("drops expired session balances and old weekly utilization", () => {
    const value = snapshot();
    const now = Date.UTC(2026, 11, 31);
    const old = formatOllamaCloudSummary(value, t, now);
    expect(old).not.toContain("Weekly 0%");
    expect(formatOllamaCloudModels(value, t, now)).not.toContain("Weekly:");
    expect(old).toContain("subscription.freshness.reset");
    value.balance = { state: "available", data: { purchasedUsd: 5, included: {
      kind: "windows", session: { remainingPercent: 88, resetsAt: new Date(now).toISOString() },
    } } };
    const summary = formatOllamaCloudSummary(value, t, now);
    expect(summary).not.toContain("88%");
    expect(summary).toContain("Purchased $5.00");
  });

  it("keeps zero utilization and upstream model names visible", () => {
    expect(formatOllamaCloudSummary(snapshot(), t, observed)).toBe(
      "free · owner@example.com · Session 0% · Weekly 0% · Activity $0.0",
    );
    expect(formatOllamaCloudModels(snapshot(), t, observed)).toBe(
      "Session: gpt-oss:120b 1 · Weekly: gpt-oss:120b 6",
    );
  });

  it("formats activity cost with one fractional digit", () => {
    const value = snapshot();
    const usage = value.usage.data;
    expect(usage?.activity).toBeDefined();
    if (usage?.activity) usage.activity.cost = "1.26";
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("Activity $1.3");
    if (usage?.activity) usage.activity.cost = "0.01718";
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("Activity $0.01718");
  });

  it("shows zero balances, precise usage and the included period reset", () => {
    const value = snapshot();
    const from = "2026-10-01T00:00:00Z",
      until = "2026-11-01T00:00:00Z";
    value.balance = {
      state: "available",
      data: {
        included: {
          kind: "credits",
          balanceUsd: 0,
          allowanceUsd: 20,
          from,
          until,
        },
        purchasedUsd: 0,
      },
    };
    value.usage.data = {
      limits: [],
      history: {
        from,
        until,
        range: "7d",
        granularity: "day",
        scope: "self",
        buckets: [],
        totals: {
          request_count: 3,
          usage_usd: 0.01718,
          groups: [{ model: "model-a", request_count: 3 }],
        },
      },
    };
    const result = formatOllamaCloudSummary(value, t, observed);
    expect(result).toContain("Included $0.00 / $20.00");
    expect(result).toContain("Purchased $0.00");
    expect(result).toContain("Usage $0.01718");
    expect(result).toContain(new Date(until).toLocaleString());
    expect(formatOllamaCloudModels(value, t)).toBe("model-a 3");

    value.balance.data!.included = {
      kind: "windows",
      session: { remainingPercent: 0, resetsAt: from },
      weekly: { remainingPercent: 75, resetsAt: until },
    };
    const windows = formatOllamaCloudSummary(value, t, observed);
    expect(windows).toContain(
      `Session 0% remaining · Resets ${new Date(from).toLocaleString()}`,
    );
    expect(windows).toContain(
      `Weekly 75% remaining · Resets ${new Date(until).toLocaleString()}`,
    );
  });

  it("prefers email and falls back to one account identifier", () => {
    const value = snapshot();
    const account = value.account.data;
    expect(account).toBeDefined();
    delete account?.email;
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("free · owner ·");

    delete account?.name;
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("free · account-1 ·");

    delete account?.id;
    expect(formatOllamaCloudSummary(value, t, observed)).toMatch(/^free · Session/);
  });

  it("keeps stale data visible and surfaces a partial endpoint failure", () => {
    const value = snapshot();
    value.status = "partial";
    value.account = {
      state: "error",
      errorKind: "authentication",
      reason: "Ollama Cloud rejected this API key",
    };
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("Session 0%");
    expect(formatOllamaCloudSummary(value, t, observed)).not.toContain("Ollama Cloud rejected this API key");

    value.status = "stale";
    value.usage.state = "stale";
    expect(formatOllamaCloudSummary(value, t, observed)).toContain("Weekly 0%");
  });
});
