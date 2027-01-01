import { describe, expect, it, vi } from "vitest";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { shareApi, type AccountResetPreview, type ShareUserGrantMap, type ShareUserPolicy } from "@/lib/api/share";
import { ShareUserGrantsEditor } from "@/components/providers/ShareUserGrantsEditor";
import { formatTokenAmount } from "@/utils/shareFormUtils";
import { grantCapabilityEdits } from "@/lib/grant-capability-preview";
import {
  bundleShareGrantHandlers,
  changedBundleUserGrants,
  createBundleShareDraft,
  type ProviderBundleShareDraft,
} from "./bundleShare";
import i18n from "@/i18n";

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const GRANT: ShareUserGrantMap = {
  "friend@example.com": {
    email: "friend@example.com",
    role: "shareto",
    active: true,
    policy: { tokenPeriod: "lifetime" },
  },
};

describe("bundleShareGrantHandlers", () => {
  it("keeps the grant change when the usage-edit change lands in the same tick", () => {
    let draft = createBundleShareDraft();
    const handlers = bundleShareGrantHandlers((apply) => {
      draft = apply(draft);
    });
    // ShareUserGrantsEditor fires both callbacks from one click; the second one
    // must not restore the grant map captured before the first.
    handlers.onChange(GRANT);
    handlers.onUsageEditsChange({});
    expect(Object.keys(draft.userGrants)).toEqual(["friend@example.com"]);
  });
});

function findButton(label: string): HTMLButtonElement {
  const button = Array.from(
    document.querySelectorAll<HTMLButtonElement>("button"),
  ).find((candidate) => candidate.textContent?.includes(label));
  if (!button) throw new Error(`button not found: ${label}`);
  return button;
}

function typeInto(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(
    window.HTMLInputElement.prototype,
    "value",
  )?.set;
  setter?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("adding a user from the email field", () => {
  const enter = (input: HTMLInputElement, init: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init });
    input.dispatchEvent(event);
    return event;
  };

  async function withDialog(policy: ShareUserPolicy, saved: boolean, run: (
    email: HTMLInputElement, change: ReturnType<typeof vi.fn>, outerKey: ReturnType<typeof vi.fn>,
  ) => Promise<void>) {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const change = vi.fn();
    const outerKey = vi.fn();
    try {
      await act(async () => root.render(
        <form onKeyDown={outerKey}>
          <ShareUserGrantsEditor value={GRANT} ownerEmail="" defaultPolicy={policy} onChange={change}
            {...(saved ? { shareId: "saved", configRevision: 1 } : {})} />
        </form>,
      ));
      await act(async () => document.getElementById("bundle-share-add")!.click());
      await run(document.querySelector<HTMLInputElement>("#share-user-email")!, change, outerKey);
    } finally {
      await act(async () => root.unmount());
      container.remove();
      vi.restoreAllMocks();
    }
  }

  it("adds once on Enter, ignoring invalid, duplicate, composing and held keys without reaching the outer form", async () => {
    await withDialog({ tokenPeriod: "lifetime" }, false, async (input, change, outerKey) => {
      for (const address of ["", "wrong", "FRIEND@example.com"]) {
        await act(async () => typeInto(input, address));
        await act(async () => { enter(input); });
      }
      await act(async () => typeInto(input, "new@example.com"));
      await act(async () => { enter(input, { isComposing: true }); });
      await act(async () => { enter(input, { repeat: true }); });
      expect(change).not.toHaveBeenCalled();
      await act(async () => { expect(enter(input).defaultPrevented).toBe(true); });
      expect(change).toHaveBeenCalledOnce();
      expect(change.mock.calls[0][0]["new@example.com"].policy.parallelLimit).toBe(10);
      expect(outerKey).not.toHaveBeenCalled();
      expect(document.querySelector('[role="dialog"]')).toBeNull();
    });
  });

  it("offers shortcuts in field order and keeps the period when the limit is lifted", async () => {
    await withDialog({ tokenPeriod: "day" }, false, async (input, change) => {
      await act(async () => typeInto(input, "new@example.com"));
      await act(async () => document.querySelector<HTMLButtonElement>('[aria-controls="share-user-limits"]')!.click());
      const field = (id: string) => document.getElementById("share-user-" + id) as HTMLInputElement;
      expect(field("period-label")).toBeNull();
      expect(field("token").labels?.length).toBe(1);
      const presets = field("token-presets").querySelectorAll("button");
      expect(presets).toHaveLength(5);
      await act(async () => presets[2].click());
      expect(field("token").value).toBe("50000000");
      expect([...field("limits").querySelectorAll("#share-user-token, #share-user-period-label, #share-user-expiry, #share-user-parallel")]
        .map(el => el.id)).toEqual(["share-user-token", "share-user-period-label", "share-user-expiry", "share-user-parallel"]);
      const expiry = field("expiry-presets").querySelectorAll("button");
      for (const [index, days] of [7, 30, 90].entries()) {
        const date = new Date();
        date.setDate(date.getDate() + days);
        await act(async () => expiry[index + 1].click());
        expect(Math.abs(new Date(field("expiry").value).getTime() - date.getTime())).toBeLessThan(60000);
      }
      await act(async () => expiry[0].click());
      expect(field("expiry").value).toBe("");
      await act(async () => typeInto(field("token"), "9007199254740993"));
      await act(async () => { enter(input); });
      expect(change).not.toHaveBeenCalled();
      expect(field("token").getAttribute("aria-invalid")).toBe("true");
      await act(async () => presets[0].click());
      expect(field("period-label")).toBeNull();
      await act(async () => { enter(input); });
      const policy = change.mock.calls[0][0]["new@example.com"].policy;
      expect(policy.tokenPeriod).toBe("day");
      expect(policy.tokenLimit).toBeUndefined();
      expect(policy.expiresAt).toBeUndefined();
    });
  });

  it("opens collapsed limits to show an error on Enter", async () => {
    await withDialog({ tokenPeriod: "accountReset" }, false, async (input, change) => {
      await act(async () => typeInto(input, "new@example.com"));
      await act(async () => { enter(input); });
      expect(document.getElementById("share-user-limits")).toBeTruthy();
      expect(document.querySelector('[role="dialog"] [role="alert"]')?.textContent)
        .toBe(i18n.t("share.userLimit.accountReset.saveFirst"));
      expect(change).not.toHaveBeenCalled();
    });
  });

  const account: AccountResetPreview = {
    shareId: "saved", configRevision: 1, complete: true, usageWatermark: 0, rows: [],
    defaultTokenPeriod: "accountReset",
    accountResetCapability: { support: "supported", syncStatus: "ready", minimumContractVersion: 8 },
  };

  it("waits for the account preview and requires a fresh press to confirm", async () => {
    vi.spyOn(shareApi, "accountResetDetails").mockResolvedValue(account);
    vi.spyOn(shareApi, "previewValueQuota").mockResolvedValue({ ready: true, configRevision: 1, rows: [] });
    let resolve!: (value: AccountResetPreview) => void;
    const preview = vi.spyOn(shareApi, "previewAccountReset").mockReturnValue(new Promise(done => { resolve = done; }));
    await withDialog({ tokenPeriod: "accountReset" }, true, async (input, change) => {
      await act(async () => typeInto(input, "new@example.com"));
      await act(async () => { enter(input); });
      await act(async () => { enter(input); });
      expect(preview).toHaveBeenCalledOnce();
      expect(document.getElementById("share-user-limits")).toBeNull();
      await act(async () => resolve(account));
      expect(document.getElementById("share-user-limits")).toBeTruthy();
      await act(async () => { enter(input, { repeat: true }); });
      expect(change).not.toHaveBeenCalled();
      await act(async () => { enter(input); });
      expect(change).toHaveBeenCalledOnce();
    });
  });

  it("keeps limits collapsed during a successful add and ignores Enter while applying", async () => {
    vi.spyOn(shareApi, "accountResetDetails").mockResolvedValue({
      ...account, accountResetCapability: { ...account.accountResetCapability, syncStatus: "initializing" },
    });
    vi.spyOn(shareApi, "valueQuotaStatus").mockResolvedValue({ items: [] });
    let finish!: () => void;
    const done = new Promise<void>(resolve => { finish = resolve; });
    vi.spyOn(shareApi, "previewValueQuota").mockImplementation(async (_, configRevision, policies) => {
      const rows = Object.keys(policies ?? {}).map(email => ({ email, effectiveFromMs: 1 }));
      if (rows.length) await done;
      return { ready: true, configRevision, rows, checks: [] };
    });
    await withDialog({ tokenPeriod: "lifetime", valueQuota: { limitUsdMicros: "1000000", tariffPolicyId: "api-equivalent-v1" } },
      true, async (input, change) => {
        await act(async () => typeInto(input, "new@example.com"));
        const add = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'))
          .find(button => button.textContent === i18n.t("common.add"))!;
        await act(async () => add.click());
        expect(add.disabled).toBe(true);
        expect(document.getElementById("share-user-limits")).toBeNull();
        await act(async () => { enter(input); });
        await act(async () => finish());
        expect(change).toHaveBeenCalledOnce();
        expect(document.querySelector('[role="dialog"]')).toBeNull();
      });
  });
});

describe("Provider Bundle share user grants", () => {
  it("keeps an active filter clearable below six and excludes protected rows from batch eligibility", async () => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const render = (count: number) => act(async () => {
      const grants = Object.fromEntries(Array.from({ length: count }, (_, i) => {
        const email = i + "@example.com";
        return [email, { ...GRANT["friend@example.com"], email, manager: i ? "routerShareMarket" : "manual" }];
      }));
      root.render(<ShareUserGrantsEditor value={grants} ownerEmail="" defaultPolicy={{ tokenPeriod: "lifetime" }} onChange={vi.fn()} />);
    });
    try {
      await render(6);
      expect(container.textContent).not.toContain(i18n.t("share.userLimit.batchEdit"));
      expect(container.textContent).toContain(i18n.t("share.userLimit.noQuotaLimit"));
      const search = () => container.querySelector<HTMLInputElement>("#bundle-share-search");
      await act(async () => typeInto(search()!, "5@"));
      await render(5);
      expect(search()?.value).toBe("5@");
      await act(async () => typeInto(search()!, ""));
      expect(search()).toBeNull();
      expect(container.querySelectorAll("tbody tr")).toHaveLength(5);
    } finally { await act(async () => root.unmount()); container.remove(); }
  });

  it("shows a compact user quota with the exact amount in its title and screen reader text", async () => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const grant = GRANT["friend@example.com"];
    try {
      await act(async () => root.render(<ShareUserGrantsEditor value={{ [grant.email]: {
        ...grant, policy: { tokenPeriod: "lifetime", tokenLimit: 20_000_000 },
      } }} ownerEmail="" defaultPolicy={{ tokenPeriod: "lifetime" }} onChange={vi.fn()} />));
      const exact = (20_000_000).toLocaleString(i18n.language);
      const amount = container.querySelector(`tbody [title="${exact}"]`);
      expect(amount?.textContent).toBe(formatTokenAmount(20_000_000, i18n.language));
      expect(amount?.getAttribute("aria-hidden")).toBe("true");
      expect(amount?.parentElement?.querySelector(".sr-only")?.textContent).toBe(exact);
      expect(amount?.parentElement?.textContent).toContain(i18n.t("share.userLimit.periodLifetime"));
    } finally { await act(async () => root.unmount()); container.remove(); }
  });

  it.each(["lifetime", "day", undefined] as const)("compares only reliable usage for the edited period (%s)", async period => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const grant = GRANT["friend@example.com"];
    const change = vi.fn();
    try {
      await act(async () => root.render(<ShareUserGrantsEditor onChange={change}
        reference={{ total: 2_000_000, average: 100_000 }} value={{ [grant.email]: {
        ...grant, policy: { tokenPeriod: "lifetime", tokenLimit: 12345678 },
        usageQuota: period && { period, effectiveTokensUsed: 152000, observedTokensUsed: 150000,
          manualOffsetTokens: 2000, observedRequestsCount: 1, rebaseApplies: true },
      } }} ownerEmail="" defaultPolicy={{ tokenPeriod: "lifetime" }} />));
      await act(async () => container.querySelector<HTMLButtonElement>('button[title="' + i18n.t("common.edit") + '"]')!.click());
      const field = document.querySelector<HTMLInputElement>("#share-user-token")!;
      expect(field.value).toBe("12345678");
      const warning = () => document.getElementById("share-user-token-stop");
      const live = document.querySelector("#share-user-token-note [aria-live]")!;
      const comparable = period === "lifetime";
      await act(async () => typeInto(field, "2M"));
      expect.soft(live.textContent).toBe(i18n.t(comparable ? "share.userLimit.remainingEstimate" : "share.userLimit.requestEstimate", {
        value: formatTokenAmount(2_000_000, i18n.language), requests: comparable ? "18" : "20",
      }));
      expect.soft(!!live.querySelector(".text-warning")).toBe(comparable);
      await act(async () => typeInto(field, "15.2万"));
      expect(!!warning()).toBe(comparable);
      if (comparable) expect.soft(live.textContent).toBe(warning()?.textContent);
      await act(async () => typeInto(field, "152,001"));
      expect(warning()).toBeNull();
      if (comparable) expect.soft(live.textContent).toBe(i18n.t("share.userLimit.belowOneRequest", {
        value: formatTokenAmount(152001, i18n.language),
      }));
      await act(async () => typeInto(field, "150k"));
      await act(async () => findButton(i18n.t("common.done")).click());
      expect(change.mock.calls[0][0][grant.email].policy.tokenLimit).toBe(150000);
    } finally { await act(async () => root.unmount()); container.remove(); }
  });

  it("batches every editable match across pages and drops selected rows when filtering", async () => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    const grants: ShareUserGrantMap = {};
    for (let i = 0; i < 31; i++) {
      const email = (i === 30 ? "other" : "match") + i + "@example.com";
      grants[email] = {
        active: true,
        email,
        role: "shareto",
        revision: 1,
        manager: i === 1 ? "routerShareMarket" : "owner",
        valueQuotaMalformed: i === 2,
        policy: { parallelLimit: 2, tokenPeriod: "lifetime" },
      };
    }
    const protectedEmails = new Set(["match3@example.com"]);
    let latest = grants;
    function Harness() {
      const [current, setCurrent] = useState(grants);
      latest = current;
      return (
        <ShareUserGrantsEditor
          value={current}
          ownerEmail=""
          defaultPolicy={{ tokenPeriod: "lifetime" }}
          protectedEmails={protectedEmails}
          onChange={setCurrent}
        />
      );
    }
    try {
      await act(async () => {
        root.render(<Harness />);
      });
      const search = container.querySelector<HTMLInputElement>('input[type="search"]')!;
      const selectAll = () => container.querySelector<HTMLButtonElement>('thead button[role="checkbox"]')!;
      expect(container.querySelectorAll("tbody tr")).toHaveLength(25);
      await act(async () => findButton(i18n.t("share.userLimit.batchEdit")).click());
      await act(async () => selectAll().click());
      await act(async () => typeInto(search, "MATCH"));
      expect(selectAll().getAttribute("aria-checked")).toBe("false");
      await act(async () => selectAll().click());
      await act(async () => findButton(i18n.t("common.next")).click());
      expect(container.querySelectorAll("tbody tr")).toHaveLength(5);
      expect(selectAll().getAttribute("aria-checked")).toBe("true");
      await act(async () => findButton(i18n.t("share.userLimit.batchEditSelected", { count: 27 })).click());
      await act(async () =>
        document.querySelector<HTMLButtonElement>("#share-user-batch-parallel-enabled")!.click(),
      );
      await act(async () =>
        typeInto(document.querySelector<HTMLInputElement>("#share-user-batch-parallel")!, "19"),
      );
      await act(async () => document.getElementById("share-user-batch-token-enabled")!.click());
      expect(document.getElementById("share-user-batch-period-label")).toBeNull();
      await act(async () => typeInto(document.querySelector<HTMLInputElement>("#share-user-batch-token")!, "1.2億"));
      expect(document.getElementById("share-user-batch-period-label")).toBeTruthy();
      await act(async () => findButton(i18n.t("share.userLimit.batchApply", { count: 27 })).click());
      expect(latest["match0@example.com"].policy.tokenLimit).toBe(120000000);
      expect(latest["match1@example.com"].policy.tokenLimit).toBeUndefined();
      for (const [email, grant] of Object.entries(latest)) {
        const excluded = ["other30", "match1", "match2", "match3"].includes(email.split("@")[0]);
        expect(grant.policy.parallelLimit, email).toBe(excluded ? 2 : 19);
      }
    } finally {
      await act(async () => root.unmount());
      container.remove();
    }
  });

  it("batch edits only opted-in fields despite unequal usage and preserves staged calibration", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    let latest = createBundleShareDraft();
    function Harness() {
      const [draft, setDraft] = useState(() => {
        const next = createBundleShareDraft();
        for (const [email, tokens] of [["a@example.com", 100], ["b@example.com", 200]] as const) {
          next.userGrants[email] = {
            email, active: true, role: "shareto", revision: 1,
            policy: { tokenPeriod: "lifetime", parallelLimit: 2, tokenLimit: 1000 },
            usageQuota: { period: "lifetime", effectiveTokensUsed: tokens, observedTokensUsed: tokens,
              manualOffsetTokens: 0, observedRequestsCount: 1, rebaseApplies: false },
          };
        }
        next.userUsageEdits = { "a@example.com": { action: "set", targetTokens: 300, expectedGrantRevision: 1 } };
        return next;
      });
      latest = draft;
      const handlers = bundleShareGrantHandlers(setDraft);
      return <ShareUserGrantsEditor value={draft.userGrants} ownerEmail="owner@example.com"
        defaultPolicy={{ tokenPeriod: "lifetime" }} usageEdits={draft.userUsageEdits}
        onChange={handlers.onChange} onUsageEditsChange={handlers.onUsageEditsChange} />;
    }
    try {
      await act(async () => { root.render(<Harness />); });
      await act(async () => { findButton(i18n.t("share.userLimit.batchEdit")).click(); });
      for (const email of ["a@example.com", "b@example.com"]) {
        await act(async () => {
          document.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("share.userLimit.selectUser", { email })}"]`)!.click();
        });
      }
      await act(async () => { findButton(i18n.t("share.userLimit.batchEditSelected", { count: 2 })).click(); });
      const checkboxes = document.querySelectorAll('[role="dialog"] button[role="checkbox"]');
      expect(checkboxes.length).toBe(6);
      for (const checkbox of checkboxes) expect(checkbox.getAttribute("aria-checked")).toBe("false");
      await act(async () => { document.querySelector<HTMLButtonElement>("#share-user-batch-parallel-enabled")!.click(); });
      const parallel = document.querySelector<HTMLInputElement>("#share-user-batch-parallel")!;
      const unlimited = document.querySelector<HTMLButtonElement>("#share-user-batch-parallel-unlimited")!;
      expect(parallel.value).toBe("");
      await act(async () => { typeInto(parallel, "12"); });
      await act(async () => { unlimited.click(); });
      expect(parallel.disabled).toBe(true);
      await act(async () => { unlimited.click(); });
      expect(parallel.value).toBe("12");
      await act(async () => { typeInto(parallel, ""); });
      await act(async () => { findButton(i18n.t("share.userLimit.batchApply", { count: 2 })).click(); });
      expect(latest.userGrants["a@example.com"].policy.parallelLimit).toBe(10);
      expect(latest.userGrants["b@example.com"].policy.parallelLimit).toBe(10);
      expect(latest.userGrants["b@example.com"].policy.tokenLimit).toBe(1000);
      expect(latest.userUsageEdits).toEqual({ "a@example.com": { action: "set", targetTokens: 300, expectedGrantRevision: 1 } });
      expect(document.querySelector('[role="dialog"]')).toBeNull();
    } finally {
      await act(async () => { root.unmount(); });
      container.remove();
    }
  });

  it("redirects a reserved market identity to the seller listing", async () => {
    const runtime = await import("@/lib/runtime");
    const invoke = vi.spyOn(runtime, "invokeCommand").mockImplementation(async (command) => {
      if (command !== "get_token_market_preview") return null;
      return {
        email:"token@example.com",supported:true,scheduleUrl:"https://example.com/token-market/?view=selling&share=s",
      };
    });
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    try {
      await act(async () => {
        root.render(<ShareUserGrantsEditor value={{}} shareId="s" configRevision={1}
          grantCapabilities ownerEmail="owner@example.com" defaultPolicy={{ tokenPeriod: "lifetime" }}
          onChange={() => {}} />);
      });
      await act(async () => findButton(i18n.t("share.userLimit.add")).click());
      await act(async () => typeInto(document.querySelector<HTMLInputElement>("#share-user-email")!, "token@example.com"));
      const status = document.querySelector('[role="dialog"] [role="status"]');
      expect(status?.textContent).toMatch(/保留身份|reserved account/);
      expect(status?.querySelector("a")?.getAttribute("href")).toBe("https://example.com/token-market/?view=selling&share=s");
    } finally {
      await act(async () => root.unmount());
      container.remove();
      invoke.mockRestore();
    }
  });

  it("starts with email, checks it inline and expands invalid limits", async () => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    try {
      await act(async () => root.render(<ShareUserGrantsEditor value={GRANT} ownerEmail=""
        defaultPolicy={{ tokenPeriod: "lifetime", tokenLimit: 500 }} shareParallelLimit={8} onChange={vi.fn()} />));
      await act(async () => document.getElementById("bundle-share-add")!.click());
      const dialog = document.querySelector('[role="dialog"]')!;
      const email = dialog.querySelector<HTMLInputElement>("#share-user-email")!;
      expect(dialog.querySelectorAll("input")).toHaveLength(1);
      expect(dialog.textContent).toContain("500");
      expect(dialog.textContent).toContain("8");
      for (const [address, key] of [["wrong", "invalidEmail"], ["FRIEND@example.com", "duplicateEmail"]]) {
        await act(async () => typeInto(email, address));
        expect(email.getAttribute("aria-invalid")).toBe("true");
        expect(dialog.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("share.validation." + key));
      }
      await act(async () => typeInto(email, "other@example.com"));
      const limits = dialog.querySelector<HTMLButtonElement>('button[aria-controls="share-user-limits"]')!;
      await act(async () => limits.click());
      expect(dialog.querySelector("#share-user-consumed-tokens")).toBeNull();
      expect(dialog.textContent).not.toContain(i18n.t("share.userLimit.clearRebase"));
      await act(async () => typeInto(dialog.querySelector("#share-user-parallel")!, "0"));
      await act(async () => limits.click());
      expect(limits.getAttribute("aria-expanded")).toBe("true");
      await act(async () => Array.from(dialog.querySelectorAll("button")).find(b => b.textContent === i18n.t("common.add"))!.click());
      expect(limits.getAttribute("aria-expanded")).toBe("true");
      expect(dialog.textContent).toContain(i18n.t("share.userLimit.parallelInvalid"));
    } finally {
      await act(async () => root.unmount());
      container.remove();
    }
  });

  it("keeps the exact grant edits for customized limits and for single and batch usage correction", async () => {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    let latest = createBundleShareDraft();
    function Harness() {
      const [draft, setDraft] = useState(latest);
      latest = draft;
      return <ShareUserGrantsEditor value={draft.userGrants} savedGrants={{}} ownerEmail=""
        defaultPolicy={{ tokenPeriod: "day" }} {...bundleShareGrantHandlers(setDraft)} />;
    }
    const field = (id: string) => document.getElementById("share-user-" + id) as HTMLInputElement;
    const submit = (label: string) => act(async () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'))
      .find(button => button.textContent === label)!.click());
    const email = "friend@example.com";
    try {
      await act(async () => root.render(<Harness />));
      await act(async () => document.getElementById("bundle-share-add")!.click());
      await act(async () => typeInto(field("email"), email));
      await act(async () => document.querySelector<HTMLButtonElement>('button[aria-controls="share-user-limits"]')?.click());
      await act(async () => typeInto(field("parallel"), "3"));
      await act(async () => typeInto(field("token"), "12345"));
      await act(async () => typeInto(field("expiry"), "2037-03-15T20:30"));
      await submit(i18n.t("common.add"));
      expect(JSON.parse(JSON.stringify(changedBundleUserGrants({}, latest.userGrants)))).toEqual({
        [email]: { expectedRevision: 0, policy: {
          tokenPeriod: "day", tokenLimit: 12345, parallelLimit: 3, expiresAt: new Date("2037-03-15T20:30").getTime(),
        } },
      });
      expect(latest.userUsageEdits).toEqual({});
      await act(async () => container.querySelector<HTMLButtonElement>('button[title="' + i18n.t("common.edit") + '"]')!.click());
      await act(async () => typeInto(field("consumed-tokens"), "230"));
      await submit(i18n.t("common.done"));
      expect(latest.userUsageEdits[email]).toEqual({ action: "set", targetTokens: 230, period: "day", source: "manual" });
      expect(container.textContent).not.toContain(i18n.t("share.userLimit.batchEdit"));
      await act(async () => document.getElementById("bundle-share-add")!.click());
      await act(async () => typeInto(field("email"), "second@example.com"));
      await submit(i18n.t("common.add"));
      await act(async () => findButton(i18n.t("share.userLimit.batchEdit")).click());
      await act(async () => container.querySelector<HTMLButtonElement>('tbody button[role="checkbox"]')!.click());
      await act(async () => findButton(i18n.t("share.userLimit.batchEditSelected", { count: 1 })).click());
      await act(async () => field("batch-consumed-enabled").click());
      await act(async () => findButton(i18n.t("share.userLimit.clearRebase")).click());
      await submit(i18n.t("share.userLimit.batchApply", { count: 1 }));
      expect(latest.userUsageEdits[email]).toEqual({ action: "clear", period: "day" });
      expect(container.textContent).toContain(i18n.t("share.userLimit.unsaved"));
    } finally {
      await act(async () => root.unmount());
      container.remove();
    }
  });

  it("adds an authorized user to a brand-new Bundle Share draft", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    let latest: ProviderBundleShareDraft = createBundleShareDraft();

    function Harness() {
      const [draft, setDraft] = useState<ProviderBundleShareDraft>(() =>
        createBundleShareDraft(),
      );
      latest = draft;
      const handlers = bundleShareGrantHandlers(setDraft);
      return (
        <ShareUserGrantsEditor
          value={draft.userGrants}
          grantCapabilities
          ownerEmail="owner@example.com"
          defaultPolicy={{ tokenPeriod: "lifetime" }}
          usageEdits={draft.userUsageEdits}
          onUsageEditsChange={handlers.onUsageEditsChange}
          onChange={handlers.onChange}
        />
      );
    }

    await act(async () => {
      root.render(<Harness />);
    });
    await act(async () => {
      findButton(i18n.t("share.userLimit.add")).click();
    });
    const email = document.querySelector<HTMLInputElement>("#share-user-email");
    expect(email).not.toBeNull();
    await act(async () => {
      typeInto(email!, "friend@example.com");
    });
    expect(document.querySelector('[role="dialog"] [role="switch"]')).toBeNull();
    await act(async () => {
      Array.from(document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')).find(b => b.textContent === i18n.t("common.add"))!.click();
    });

    expect(Object.keys(latest.userGrants).sort()).toEqual([
      "friend@example.com",
      "owner@example.com",
    ]);
    expect(latest.userGrants["friend@example.com"].role).toBe("shareto");
    expect(latest.userGrants["friend@example.com"].policy.parallelLimit).toBe(10);
    expect(latest.userGrants["friend@example.com"].policy.allowedOperations).toBeUndefined();
    expect(grantCapabilityEdits({}, latest.userGrants)).toEqual({});

    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  it("hides row checkboxes until batch edit is started", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);

    function Harness() {
      const [draft, setDraft] = useState<ProviderBundleShareDraft>(() => {
        const next = createBundleShareDraft();
        next.userGrants = {
          "owner@example.com": {
            email: "owner@example.com",
            role: "owner",
            active: true,
            policy: { tokenPeriod: "lifetime" },
          },
          "friend@example.com": {
            email: "friend@example.com",
            role: "shareto",
            active: true,
            policy: { tokenPeriod: "lifetime" },
          },
        };
        return next;
      });
      const handlers = bundleShareGrantHandlers(setDraft);
      return (
        <ShareUserGrantsEditor
          value={draft.userGrants}
          ownerEmail="owner@example.com"
          defaultPolicy={{ tokenPeriod: "lifetime" }}
          usageEdits={draft.userUsageEdits}
          onUsageEditsChange={handlers.onUsageEditsChange}
          onChange={handlers.onChange}
        />
      );
    }

    await act(async () => {
      root.render(<Harness />);
    });
    expect(
      document.querySelectorAll('button[role="checkbox"]').length,
    ).toBe(0);

    await act(async () => {
      findButton(i18n.t("share.userLimit.batchEdit")).click();
    });
    expect(
      document.querySelectorAll('button[role="checkbox"]').length,
    ).toBeGreaterThan(0);
    expect(
      document.querySelectorAll(
        `button[aria-label="${i18n.t("common.edit")}"]`,
      ).length,
    ).toBeGreaterThan(0);

    await act(async () => {
      root.unmount();
    });
    container.remove();
  });
});

describe("USD-equivalent rows", () => {
  it("keeps a grant with unreadable USD fields read-only and shows the enforced policy beside a schedule", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    const usd = (micros: string) => ({ limitUsdMicros: micros, tariffPolicyId: "api-equivalent-v1" as const });
    const grants: ShareUserGrantMap = {
      "owner@example.com": { email: "owner@example.com", role: "owner", active: true, policy: { tokenPeriod: "lifetime" } },
      "broken@example.com": { email: "broken@example.com", role: "shareto", active: true, valueQuotaMalformed: true,
        policy: { tokenPeriod: "day", valueQuota: { limitUsdMicros: "01" } as never } },
      "waiting@example.com": { email: "waiting@example.com", role: "shareto", active: true,
        policy: { tokenPeriod: "day", tokenLimit: 1234 },
        pendingValueQuota: { policy: { tokenPeriod: "day", valueQuota: usd("10000000") }, effectiveFromMs: Date.UTC(2030, 0, 1), retainAccess: true } },
    };
    function Harness() {
      const [value, setValue] = useState(grants);
      return <ShareUserGrantsEditor value={value} ownerEmail="owner@example.com" defaultPolicy={{ tokenPeriod: "lifetime" }} onChange={setValue} />;
    }
    try {
      await act(async () => { root.render(<Harness />); });
      const rows = Array.from(document.querySelectorAll("tbody tr"));
      const broken = rows.find((row) => row.textContent?.includes("broken@example.com"))!;
      expect(broken.textContent).toContain(i18n.t("share.userLimit.valueQuota.malformed"));
      expect(broken.querySelector(`button[aria-label="${i18n.t("common.edit", { defaultValue: "编辑" })}"]`)).toBeNull();
      const waiting = rows.find((row) => row.textContent?.includes("waiting@example.com"))!;
      // The enforced Token limit stays visible; the USD policy is a line under it.
      expect(waiting.textContent).toContain((1234).toLocaleString());
      expect(waiting.textContent).toContain("US$10");
      await act(async () => { findButton(i18n.t("share.userLimit.batchEdit")).click(); });
      expect(document.querySelector(`button[aria-label="${i18n.t("share.userLimit.selectUser", { email: "broken@example.com" })}"]`)).toBeNull();
      expect(document.querySelector(`button[aria-label="${i18n.t("share.userLimit.selectUser", { email: "waiting@example.com" })}"]`)).not.toBeNull();
    } finally {
      await act(async () => { root.unmount(); });
      container.remove();
    }
  });
});


describe("scheduled quota permission editing", () => {
  it("stages a capability restriction without demanding an immediate unit conversion", async () => {
    const container = document.createElement("div"); document.body.appendChild(container);
    const root = createRoot(container);
    const waiting: ShareUserGrantMap = {
      "owner@example.com": { email: "owner@example.com", active: true, role: "owner", policy: { tokenPeriod: "day" } },
      "waiting@example.com": { email: "waiting@example.com", active: true, role: "shareto", revision: 1,
        policy: { tokenPeriod: "day", tokenLimit: 1000, allowedOperations: ["tool.web_search"] },
        pendingValueQuota: { policy: { tokenPeriod: "day", valueQuota: { limitUsdMicros: "10000000", tariffPolicyId: "api-equivalent-v1", unpricedUsage: "reject" } }, effectiveFromMs: Date.UTC(2030, 0, 1), retainAccess: true },
      },
    };
    let latest = waiting;
    function Harness() {
      const [value, setValue] = useState(waiting); latest = value;
      return <ShareUserGrantsEditor value={value} savedGrants={waiting} shareId="saved-share" configRevision={1} grantCapabilities
        ownerEmail="owner@example.com" defaultPolicy={{tokenPeriod:"day"}} onChange={setValue} />;
    }
    try {
      await act(async () => root.render(<Harness />));
      const row = Array.from(container.querySelectorAll("tbody tr")).find(row => row.textContent?.includes("waiting@example.com"))!;
      await act(async () => row.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("common.edit")}"]`)!.click());
      const permissionField = Array.from(document.querySelectorAll("fieldset")).find(field =>
        field.querySelector("legend")?.textContent === i18n.t("share.grantMedia.title"),
      );
      const toggle = permissionField?.querySelector<HTMLButtonElement>('[role="switch"]')!;
      expect(toggle.getAttribute("aria-checked")).toBe("true");
      await act(async () => toggle.click());
      await act(async () => findButton(i18n.t("common.done")).click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expect(latest["waiting@example.com"].policy.allowedOperations).toEqual([]);
      expect(latest["waiting@example.com"].pendingValueQuota).toEqual(waiting["waiting@example.com"].pendingValueQuota);
      expect(latest["waiting@example.com"].quotaUnitConversion).toBeUndefined();
      expect(changedBundleUserGrants(waiting, latest, true)).toBeUndefined();
      expect(grantCapabilityEdits(waiting, latest)).toEqual({ "waiting@example.com": { expectedRevision: 1, operations: [] } });
    } finally { await act(async () => root.unmount()); container.remove(); }
  });
});

describe("lifting a USD-equivalent limit", () => {
  const email = "friend@example.com";
  const limited: ShareUserGrantMap = {
    "owner@example.com": { email: "owner@example.com", active: true, role: "owner", policy: { tokenPeriod: "day" } },
    [email]: { email, active: true, role: "shareto", revision: 4,
      policy: { tokenPeriod: "accountReset", valueQuota: { limitUsdMicros: "700000000", tariffPolicyId: "api-equivalent-v1" } } },
  };
  const unlimitedName = () => i18n.t("share.userLimit.valueQuota.limit") + ": " + i18n.t("share.unlimited");
  const checkbox = () => document.querySelector<HTMLButtonElement>(`[role="dialog"] [role="checkbox"][aria-label="${unlimitedName()}"]`)!;
  const amount = () => document.querySelector<HTMLInputElement>("#share-user-token, #share-user-batch-token")!;

  async function open(run: (latest: () => ShareUserGrantMap, container: HTMLElement) => Promise<void>) {
    const preview = vi.spyOn(shareApi, "previewValueQuota").mockImplementation(async (_share, configRevision, policies) => ({
      shareId: "saved-share", configRevision, ready: true, capabilityReady: true, checks: [], invalidRows: [],
      rows: Object.keys(policies ?? {}).map((email) => ({ email, ready: true, reasonCode: "ready", effectiveFromMs: 1 })),
    }) as never);
    const account = vi.spyOn(shareApi, "previewAccountReset").mockRejectedValue(new Error("the ledger is being checked"));
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    let latest = limited;
    function Harness() {
      const [value, setValue] = useState(limited); latest = value;
      return <ShareUserGrantsEditor value={value} savedGrants={limited} shareId="saved-share" configRevision={7}
        ownerEmail="owner@example.com" defaultPolicy={{ tokenPeriod: "day" }} onChange={setValue} onUsageEditsChange={() => undefined} />;
    }
    try {
      await act(async () => root.render(<Harness />));
      await run(() => latest, container);
    } finally {
      await act(async () => root.unmount()); container.remove(); preview.mockRestore(); account.mockRestore();
    }
  }
  const expectLifted = (grant: ShareUserGrantMap[string]) => {
    expect(grant.policy.valueQuota).toBeUndefined();
    expect(grant.policy.tokenLimit).toBeUndefined();
    expect(grant.policy.tokenPeriod).toBe("accountReset");
    expect(grant.quotaUnitConversion).toBeUndefined();
  };

  it("saves one user without a limit, a conversion or an account projection", async () => {
    await open(async (latest, container) => {
      const row = Array.from(container.querySelectorAll("tbody tr")).find((row) => row.textContent?.includes(email))!;
      await act(async () => row.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("common.edit")}"]`)!.click());
      expect(checkbox().getAttribute("aria-checked")).toBe("false");
      expect(document.getElementById("share-user-period-label")).toBeTruthy();
      expect(amount().value).toBe("700");
      await act(async () => checkbox().click());
      expect(checkbox().getAttribute("aria-checked")).toBe("true");
      expect(document.getElementById("share-user-period-label")).toBeNull();
      expect(amount().value).toBe("");
      // Typing an amount, or unticking, brings a limit back.
      await act(async () => checkbox().click());
      expect(amount().value).toBe("700");
      await act(async () => checkbox().click());
      await act(async () => typeInto(amount(), "5"));
      expect(checkbox().getAttribute("aria-checked")).toBe("false");
      // A cleared amount is an unfinished edit, not "unlimited".
      await act(async () => typeInto(amount(), ""));
      await act(async () => findButton(i18n.t("common.done")).click());
      expect(document.querySelector('[role="dialog"]')?.textContent).toContain(i18n.t("share.userLimit.valueQuota.amountError.empty"));
      await act(async () => checkbox().click());
      await act(async () => new Promise((resolve) => setTimeout(resolve, 500)));
      await act(async () => findButton(i18n.t("common.done")).click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expectLifted(latest()[email]);
    });
  });

  it("offers the same choice in a batch edit", async () => {
    await open(async (latest, container) => {
      await act(async () => findButton(i18n.t("share.userLimit.batchEdit")).click());
      const row = Array.from(container.querySelectorAll("tbody tr")).find((row) => row.textContent?.includes(email))!;
      await act(async () => row.querySelector<HTMLButtonElement>('[role="checkbox"]')!.click());
      await act(async () => findButton(i18n.t("share.userLimit.batchEditSelected", { count: 1 })).click());
      await act(async () => document.querySelector<HTMLButtonElement>("#share-user-batch-token-enabled")!.click());
      expect(checkbox().getAttribute("aria-checked")).toBe("false");
      await act(async () => checkbox().click());
      await act(async () => new Promise((resolve) => setTimeout(resolve, 500)));
      await act(async () => findButton(i18n.t("share.userLimit.batchApply", { count: 1 })).click());
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      expectLifted(latest()[email]);
    });
  });
});
