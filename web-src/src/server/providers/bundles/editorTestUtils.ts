import type { ProviderBundleView } from "@/lib/api/providers";
import { familyById } from "@/server/providerRegistry";
import { act } from "react";
import type { EditorSection } from "./EditorSectionNav";

const CARD_SECTIONS: Record<string, EditorSection> = {
  "#bundle-card-connection": "connection",
  "#bundle-card-repair": "connection",
  "#bundle-card-surfaces": "models",
  "#bundle-card-share": "access",
  "#bundle-card-clients": "access",
  "#bundle-card-diagnostics": "health",
  "#bundle-card-features": "advanced",
  "#bundle-card-account-ops": "advanced",
  "#bundle-card-identity": "advanced",
  "#bundle-card-transport": "advanced",
};

/** Goes to an editor section the way a user does; unknown selectors stay put. */
export async function visitSection(container: Element, target: string) {
  const section = CARD_SECTIONS[target] ?? target;
  const nav = container.querySelector<HTMLButtonElement>("#bundle-nav-" + section);
  if (nav && nav.getAttribute("aria-selected") !== "true") await act(async () => nav.click());
  // While creating, everything but the connection sits under one disclosure.
  const more = container.querySelector<HTMLButtonElement>("#bundle-more");
  if (CARD_SECTIONS[target] && section !== "connection" && more?.getAttribute("aria-expanded") === "false")
    await act(async () => more.click());
}

export function customBundleFixture(): ProviderBundleView {
  const family = familyById("family.custom_http")!;
  return {
    id: "custom-bundle", familyId: family.familyId, name: "Custom", revision: 1,
    modelPolicyScope: "global", testApp: "codex", surfaceTestModels: {}, transport: {},
    supportedApps: ["claude", "codex", "gemini"], enabledApps: ["codex"],
    credentialConfigured: true, credentialSlots: [],
    surfaces: Object.fromEntries(family.surfaces.map(({app, profileId}) => [app, {
      app, profileId, revision: 1, providerType: "custom", providerTypeId: "custom",
      provider: { id: "custom-bundle", name: "Custom", settingsConfig: {
        env: app === "codex" ? { OPENAI_BASE_URL: "https://example.invalid/v1" } : {},
        modelMapping: { mode: "passthrough" },
      } },
      identity: { status: "bound" }, credentialConfigured: app === "codex",
      credentialSlots: app === "codex" ? ["/settingsConfig/apiKey"] : [],
      customBinding: {
        upstreamProtocol: app === "codex" ? "open_ai_responses" : app === "claude" ? "anthropic_messages" : "gemini_native",
        authScheme: app === "gemini" ? "api_key" : "bearer",
      },
    }])),
  };
}
