import { openModelDetails } from "./modelDetails.test-helper";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { OAuthModelMenu, OAuthModelMenuScope } from "@/lib/api/providers";
import { OAuthUpstreamModelInput, useOAuthModelMenu } from "./OAuthModelSelector";

const fetchMenu = vi.hoisted(() => vi.fn());
vi.mock("@/lib/api/providers", () => ({ providersApi: { fetchOAuthModelMenu: fetchMenu } }));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const row = (id: string, upstreamModel = id) => ({
  id, upstreamModel, displayName: null, note: null, upstreamDefault: false,
});
function fixture(scope: OAuthModelMenuScope): OAuthModelMenu {
  const shared = row("display-alias", "wire-model");
  return {
    scope, status: "ready", source: "fixture", fetchedAtMs: null, suggestions: [],
    apps: {
      claude: { fixed: [shared, row("claude-only")], test: [row("claude-test")], diagnostic: [] },
      codex: { fixed: [shared, row("codex-only")], test: [row("codex-test")], diagnostic: [] },
    },
  };
}

function Harness({ binding }: { binding: OAuthModelMenuScope | null }) {
  const control = useOAuthModelMenu(binding);
  const [fixed, setFixed] = useState("keep-this-fixed");
  const [test, setTest] = useState("keep-this-test");
  return <>
    <OAuthUpstreamModelInput aria-label="fixed" value={fixed} onValueChange={setFixed}
      catalog={{ control, apps: ["claude", "codex"], purpose: "fixed" }} />
    <OAuthUpstreamModelInput aria-label="test" value={test} onValueChange={setTest}
      catalog={{ control, apps: ["codex"], purpose: "test" }} />
  </>;
}

const scope = (accountId: string): OAuthModelMenuScope => ({
  accountId, familyId: "family.qoder_cosy", authIdentityGeneration: 1, saved: [],
});
const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });

it("shares one query across fields, intersects fixed values, and preserves manually typed values on refresh", async () => {
  const binding = scope("first-account");
  fetchMenu.mockReset();
  fetchMenu.mockImplementation(async (key, force) => force
    ? { ...fixture(key), apps: {}, status: "auth_failed" }
    : fixture(key));
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const client = new QueryClient();
  try {
    await act(async () => root.render(<QueryClientProvider client={client}><Harness binding={binding} /></QueryClientProvider>));
    await settle();
    const fixed = container.querySelector<HTMLInputElement>('input[aria-label="fixed"]')!;
    const test = container.querySelector<HTMLInputElement>('input[aria-label="test"]')!;
    expect(fetchMenu).toHaveBeenCalledTimes(1);
    expect(fixed.value).toBe("keep-this-fixed");
    expect(test.value).toBe("keep-this-test");
    const selectOnlyOption = async (input: HTMLInputElement, expected: string) => {
      const trigger = input.parentElement!.querySelector<HTMLButtonElement>(
        `button[aria-label="${i18n.t("buddyModels.choose")}"]`,
      )!;
      await act(async () => trigger.click());
      const options = Array.from(document.querySelectorAll<HTMLButtonElement>('button[role="option"]'));
      expect(options.map((button) => button.textContent)).toEqual([expect.stringContaining(expected)]);
      await act(async () => options[0].click());
      // Radix restores focus asynchronously on close. Opening the next menu
      // before that happens lets the old trigger steal focus and dismiss it.
      await vi.waitFor(() => expect(document.activeElement).toBe(trigger));
    };
    await selectOnlyOption(fixed, "display-alias");
    expect(fixed.value).toBe("wire-model");
    expect(test.value).toBe("keep-this-test");
    await selectOnlyOption(test, "codex-test");
    expect(test.value).toBe("codex-test");
    const refresh = fixed.parentElement!.querySelector<HTMLButtonElement>(
      `button[aria-label="${i18n.t("buddyModels.refresh")}"]`,
    )!;
    await act(async () => refresh.click());
    await settle();
    expect(fetchMenu).toHaveBeenLastCalledWith(binding, true, expect.any(AbortSignal));
    expect(container.textContent).toContain(i18n.t("oauthModelMenu.auth_failed"));
    expect(fixed.value).toBe("wire-model");
    expect(test.value).toBe("codex-test");
  } finally {
    await act(async () => root.unmount());
    client.clear();
    container.remove();
  }
});

it("ignores a late result after switching the bound account", async () => {
  let finishOld!: (value: OAuthModelMenu) => void;
  let oldSignal: AbortSignal | undefined;
  const old = scope("old-account");
  const next = scope("new-account");
  fetchMenu.mockReset();
  fetchMenu.mockImplementation((binding: OAuthModelMenuScope, _force, signal: AbortSignal) => {
    if (binding.accountId === old.accountId) {
      oldSignal = signal;
      return new Promise<OAuthModelMenu>((resolve) => { finishOld = resolve; });
    }
    return Promise.resolve(fixture(binding));
  });
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  const client = new QueryClient();
  const render = (binding: OAuthModelMenuScope) => act(async () =>
    root.render(<QueryClientProvider client={client}><Harness binding={binding} /></QueryClientProvider>));
  try {
    await render(old);
    await render(next);
    await act(async () => finishOld({ ...fixture(old), status: "auth_failed" }));
    await settle();
    expect(oldSignal?.aborted).toBe(true);
    expect(container.textContent).not.toContain(i18n.t("oauthModelMenu.auth_failed"));
    expect((await openModelDetails(container)).textContent).toContain(i18n.t("oauthModelMenu.ready"));
  } finally {
    await act(async () => root.unmount());
    client.clear();
    container.remove();
  }
});
