import { renderToStaticMarkup } from "react-dom/server";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { expect, it } from "vitest";
import i18n from "@/i18n";
import { SubscriptionQuotaView } from "@/components/SubscriptionQuotaFooter";
import type { SubscriptionQuota } from "@/types/subscription";
import type { ProviderBundleView } from "@/lib/api/providers";
import { ProviderBundleCard } from "./ProviderBundleCard";

it("renders only positively verified agent marks and no candidate list", async () => {
  await i18n.changeLanguage("en");
  const apps = ["claude", "codex"];
  const bundle = {
    id: "test",
    name: "Devin",
    familyId: "family.devin_oauth",
    testApp: "codex",
    enabledApps: apps,
    supportedApps: apps,
    surfaces: Object.fromEntries(
      apps.map((app) => [
        app,
        {
          app,
          profileId: app + ".devin_oauth",
          providerTypeId: "devin_oauth",
          provider: { id: "test", name: "Devin", meta: { providerType: "devin_oauth" }, settingsConfig: {} },
        },
      ]),
    ),
  } as ProviderBundleView;
  const noop = () => {};
  const html = renderToStaticMarkup(
    <QueryClientProvider client={new QueryClient()}>
      <ProviderBundleCard
        bundle={bundle}
        accounts={[]}
        onEdit={noop}
        onDuplicate={noop}
        onDiagnose={noop}
        onRepair={noop}
        onClients={noop}
        onPrepareAccess={noop}
        onDelete={noop}
      />
    </QueryClientProvider>,
  );
  const div = document.createElement("div");
  div.innerHTML = html;
  const logos = div.querySelector('[aria-label="' + i18n.t("providerBundle.cardClients") + '"]')!;
  // Claude Code, CodeBuddy and WorkBuddy. Codex 0.177.3 and Grok are fixture-only.
  expect(logos.querySelectorAll("button")).toHaveLength(3);
  expect(logos.innerHTML).not.toContain("Pi Agent");
  expect(logos.textContent).toBe("");
});

it("uses measured utilization, omits redundant percent counts and localizes the expiry", async () => {
  await i18n.changeLanguage("zh");
  const quota = {
    tool: "devin_oauth",
    success: true,
    credentialStatus: "valid",
    subscription: { planLabel: "Pro", periodEndAt: new Date(Date.now() + 864000000).toISOString() },
    tiers: [
      {
        name: "weekly",
        label: "Weekly",
        used: 22,
        limit: 100,
        unit: "percent",
        utilization: 22,
        resetsAt: null,
      },
    ],
  } as SubscriptionQuota;
  const html = renderToStaticMarkup(
    <SubscriptionQuotaView
      quota={quota}
      loading={false}
      inline
      refetch={() => {}}
      appIdForExpiredHint="devin_oauth"
    />,
  );
  expect(html).toContain('aria-valuenow="22"');
  expect(html).toContain("10天");
  expect(html).not.toContain("22/100");
});
