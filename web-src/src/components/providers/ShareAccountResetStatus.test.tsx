import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import type { AccountResetPreview } from "@/lib/api/share";
import { ShareAccountResetStatus } from "./ShareAccountResetStatus";

it("keeps a normal ledger in the hover details and shows only current alerts inline", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  const language = i18n.language;
  const health = { revisionCount: 465490, admissionLimit: 1000000, capacityWarning: true, retentionPolicy: "retainAllExactRevisions" };
  const preview: AccountResetPreview = {
    shareId: "example", configRevision: 1, complete: true, usageWatermark: 465490,
    defaultTokenPeriod: "accountReset", rows: [], ledgerHealth: health,
    accountResetCapability: { support: "supported", syncStatus: "ready", minimumContractVersion: 8 },
  };
  try {
    await i18n.changeLanguage("en");
    await act(async () => root.render(<ShareAccountResetStatus preview={preview} />));
    const trigger = container.querySelector<HTMLButtonElement>('button[aria-label="Account cycle details"]')!;
    expect(trigger).toBeTruthy();
    expect(document.body.textContent).not.toContain("465,490");
    expect(container.textContent).not.toContain("Client ledger");
    await act(async () => {
      trigger.dispatchEvent(new PointerEvent("pointerover", { bubbles: true, pointerType: "mouse" }));
      await new Promise(resolve => setTimeout(resolve, 280));
    });
    expect(document.querySelector("[data-policy-detail=preview]")?.textContent)
      .toContain("Online revisions 465,490 / 1,000,000");
    await act(async () => {
      trigger.dispatchEvent(new PointerEvent("pointerout", { bubbles: true, pointerType: "mouse" }));
      await new Promise(resolve => setTimeout(resolve, 300));
    });
    expect(document.body.textContent).not.toContain("465,490");
    const warning: AccountResetPreview = { ...preview,
      ledgerHealth: { ...health, level: "warning", estimatedDaysRemaining: 3.96 } };
    await act(async () => root.render(<ShareAccountResetStatus preview={warning} />));
    expect(container.textContent).toContain("Warning · Client ledger at 46.5%");
    expect(container.textContent).toContain("About 4 d");
    await act(async () => root.render(<ShareAccountResetStatus preview={warning} loadFailed />));
    expect(container.textContent).not.toContain("Client ledger");
    await act(async () => root.render(<ShareAccountResetStatus preview={{ ...preview,
      ledgerHealth: { ...health, level: "limited", capacityLimited: true } }} />));
    expect(container.textContent).toContain("USD-equivalent quotas are unaffected");
  } finally {
    await act(async () => root.unmount());
    container.remove();
    await i18n.changeLanguage(language);
    vi.unstubAllGlobals();
  }
});

it("identifies the affected grant and keeps offline review instructions inside the details popover", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("ResizeObserver", class {
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  const language = i18n.language;
  const ref = "request_0123456789abcdef";
  const preview: AccountResetPreview = {
    shareId: "example", configRevision: 2, complete: true, usageWatermark: 4,
    defaultTokenPeriod: "accountReset", rows: [],
    accountResetCapability: { support: "supported", syncStatus: "ready", minimumContractVersion: 8 },
    diagnostics: {
      capacityLimited: false, readAtMs: 10, ledgerError: true, boundaryNeedsReconcile: false,
      cycleSyncStatus: "ready", recovery: { status: "needsReview", count: 1, cause: "write", checkReason: "valueEvidence",
        firstAtMs: 1, lastAtMs: 5, attempts: 7, ownerBlocked: true, blockedUserCount: 1, requestRef: ref, offlinePreview: true },
    },
  };
  const onRecheck = vi.fn();
  try {
    await i18n.changeLanguage("zh");
    await act(async () => root.render(<ShareAccountResetStatus preview={preview} onRecheck={onRecheck} />));
    expect(container.textContent).toContain("周期已确认");
    expect(container.textContent).toContain("已暂停 1 名用户的 API 调用，含所有者");
    expect(container.textContent).toContain("美元等值用量待核实");
    expect(document.body.textContent).not.toContain(ref);
    await act(async () => container.querySelector<HTMLButtonElement>("button[aria-label]")!.click());
    expect(document.body.textContent).toContain(`repair-share-usage --request-ref ${ref}`);
    expect(onRecheck).not.toHaveBeenCalled();
    const malformed: AccountResetPreview = {
      ...preview, diagnostics: { ...preview.diagnostics!, recovery: {
        ...preview.diagnostics!.recovery!, requestRef: ref + " --apply invalid",
      } },
    };
    await act(async () => root.render(<ShareAccountResetStatus preview={malformed} />));
    expect(document.body.textContent).not.toContain(ref);
    expect(document.body.textContent).not.toContain("repair-share-usage");
    await act(async () => root.render(<ShareAccountResetStatus preview={preview} loadFailed />));
    expect(document.body.textContent).not.toContain("美元等值用量待核实");
  } finally {
    await act(async () => root.unmount());
    container.remove();
    await i18n.changeLanguage(language);
    vi.unstubAllGlobals();
  }
});
