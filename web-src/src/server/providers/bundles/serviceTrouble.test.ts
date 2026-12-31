import { expect, it } from "vitest";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { ProviderHealth } from "@/types/proxy";
import type { ProviderBundleUsage } from "@/types/usage";
import shared from "../../../../../assets/contract/service-trouble-cases.json";
import { serviceTrouble } from "./serviceTrouble";

const bundle = { familyId: "family.custom_http", enabledApps: ["codex"] } as ProviderBundleView;
const failed = { status: "unhealthy", probe_support: "supported" } as ProviderHealth;
const traffic = { surfaces: [{ app: "codex", failing: { count: 3 } }] } as ProviderBundleUsage;

// The Rust alerts read the same file; change both sides together.
it.each(shared.cases)("shared case: $name", ({ familyId, enabledApps, requiresLogin, failing, health, expected }) => {
  const result = serviceTrouble(
    { familyId, enabledApps } as ProviderBundleView,
    requiresLogin ?? undefined,
    { surfaces: failing.map(({ app, ...row }) => ({ app, failing: { count: 3, ...row } })) } as unknown as ProviderBundleUsage,
    (health ?? undefined) as ProviderHealth | undefined,
  );
  expect(result.troubled).toBe(expected.troubled);
  expect(result.expired).toBe(expected.reason === "login");
});

it("counts login and enabled app failures, with login taking priority", () => {
  expect(serviceTrouble(bundle, true).troubled).toBe(true);
  expect(serviceTrouble(bundle, true, traffic, failed).failing).toEqual([]);
  expect(serviceTrouble(bundle, false, traffic).troubled).toBe(true);
  expect(serviceTrouble({ ...bundle, enabledApps: ["claude"] }, false, traffic).troubled).toBe(false);
});

it("counts only confirmed, supported probe failures", () => {
  expect(serviceTrouble(bundle, false, undefined, failed).troubled).toBe(true);
  for (const health of [undefined, { ...failed, confirmation_pending: true },
    { ...failed, probe_support: "unsupported" }, { ...failed, status: "degraded" },
    { ...failed, status: "unknown" }, { ...failed, status: "healthy" }] as const) {
    expect(serviceTrouble(bundle, false, undefined, health).troubled).toBe(false);
  }
});

it.each(["family.cursor_oauth", "family.antigravity_oauth", "family.deepseek_account"])(
  "ignores retired or archived %s", familyId => {
    expect(serviceTrouble({ ...bundle, familyId }, true, traffic, failed).troubled).toBe(false);
  },
);
