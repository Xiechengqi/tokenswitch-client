import { describe, expect, it } from "vitest";

import type { ProviderResource } from "@/lib/api/providers";

import { providerResourceSupportsOperation } from "./providerOperations";

function resource(
  profileId?: string,
  customBinding?: ProviderResource["customBinding"],
): ProviderResource {
  return {
    app: "claude",
    provider: { id: "provider-1", name: "Provider", settingsConfig: {} },
    providerType: "claude",
    providerTypeId: "claude",
    revision: 1,
    profileId,
    customBinding,
    identity: { status: "bound" },
    credentialConfigured: true,
    credentialSlots: ["/settingsConfig/apiKey"],
  };
}

describe("providerResourceSupportsOperation", () => {
  it("enables both Anthropic API Key tests from its fixed driver", () => {
    const anthropic = resource("claude.anthropic_api_key");

    expect(providerResourceSupportsOperation(anthropic, "test")).toBe(true);
    expect(providerResourceSupportsOperation(anthropic, "connectivity")).toBe(
      true,
    );
  });

  it.each(["kiro_oauth", "amazon_q_oauth", "github_copilot"])("enables native model tests for %s", (provider) => {
    const subscription = resource(`claude.${provider}`);

    expect(providerResourceSupportsOperation(subscription, "test")).toBe(true);
    expect(providerResourceSupportsOperation(subscription, "connectivity")).toBe(true);
  });

  it("disables retired model tests for Cursor OAuth and API key profiles", () => {
    expect(
      providerResourceSupportsOperation(resource("claude.cursor_oauth"), "test"),
    ).toBe(false);
    expect(
      providerResourceSupportsOperation(
        resource("claude.cursor_api_key"),
        "test",
      ),
    ).toBe(false);
  });

  it("resolves Custom HTTP operations from its protocol and auth binding", () => {
    const custom = resource("claude.custom_http", {
      upstreamProtocol: "anthropic_messages",
      authScheme: "api_key",
    });

    expect(providerResourceSupportsOperation(custom, "test")).toBe(true);
    expect(providerResourceSupportsOperation(custom, "discovery")).toBe(true);
  });

  it("allows legacy callers to use their compatibility fallback", () => {
    expect(providerResourceSupportsOperation(resource(), "test")).toBe(
      undefined,
    );
  });
});
