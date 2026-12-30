import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { backupsApi, type BackupList } from "@/lib/api/settings";
import { ModelTestConfigPanel } from "@/components/usage/ModelTestConfigPanel";
import { BackupListSection } from "./BackupListSection";

vi.mock("@/lib/api", async () => import("@/lib/api/settings"));
vi.mock("@/lib/api/providers", () => ({
  providersApi: {
    getHealthCheckConfig: async () => ({
      timeoutSeconds: 10, maxRetries: 1, degradedThresholdSeconds: 5,
      testModels: { claude: "", codex: "", gemini: "" },
    }),
  },
}));
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn() } }));

const time = 1798565406266;
const date = (ms: number) => new Date(ms).toLocaleString(i18n.language);
const kinds = ["automatic", "manual", "preRestore", "other"] as const;
let client: QueryClient;
let container: HTMLDivElement;
let root: Root;
let list: BackupList;

async function render() {
  await act(async () => {
    client.setQueryData(["db-backups"], list);
    root.render(
      <QueryClientProvider client={client}>
        <BackupListSection onSettingsChange={async () => true} />
      </QueryClientProvider>,
    );
  });
}

beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  await i18n.changeLanguage("zh");
  client = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  list = {
    backups: kinds.map((kind) => ({
      kind, filename: "backup-" + kind, createdAt: String(time), sizeBytes: 2048,
    })),
    status: { lastAutomaticAtMs: time, nextAutomaticAtMs: time + 100000, lastFailure: null },
  };
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  client.clear();
  vi.restoreAllMocks();
});

describe("BackupListSection", () => {
  it("shows localized milliseconds, names, all four kinds, sizes and full IDs", async () => {
    await i18n.changeLanguage("ja");
    list.backups.push({ ...list.backups[1], filename: "backup-extra", displayName: "保存版" });
    await render();
    for (const kind of kinds) {
      expect(container.querySelector(`[title="backup-${kind}"]`)?.textContent)
        .toBe(i18n.t(`settings.backupManager.kind.${kind}`));
    }
    expect(container.textContent).toContain("保存版");
    expect(container.textContent).toContain(date(time));
    expect(container.textContent).toContain("2.0 KB");
    expect(container.textContent).not.toContain("Invalid Date");
  });

  it("refreshes the displayed name after renaming", async () => {
    const rename = vi.spyOn(backupsApi, "renameDbBackup").mockResolvedValue("backup-automatic");
    vi.spyOn(backupsApi, "listDbBackups").mockResolvedValue({
      ...list, backups: [{ ...list.backups[0], displayName: "升级前" }],
    });
    await render();
    await act(async () => container.querySelector<HTMLButtonElement>('[title="重命名"]')!.click());
    const input = container.querySelector<HTMLInputElement>('input[placeholder="输入新名称"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "升级前");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    expect(rename).toHaveBeenCalledWith("backup-automatic", "升级前");
    expect(container.textContent).toContain("升级前");
  });

  it("shows the last and next automatic backup", async () => {
    await render();
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(container.textContent).toContain(`上次自动备份：${date(time)} · 下次：${date(time + 100000)}`);
    expect(container.textContent).toContain("手动备份和改过名的备份不会自动删除。");
  });

  it("shows the localized integrity warning even when automatic backups are off", async () => {
    list.status.nextAutomaticAtMs = null;
    list.status.databaseIntegrityWarning = "SQLite verification failed";
    await render();
    expect(container.querySelector('[role="alert"]')?.textContent)
      .toBe("数据库检查发现损坏，请先用备份恢复，再重启 Client。");
    await act(async () => { await i18n.changeLanguage("en"); });
    expect(container.querySelector('[role="alert"]')?.textContent)
      .toBe("The database check found corruption. Restore from a backup before restarting Client.");
  });

  it("shows the first scheduled backup with an empty list", async () => {
    list.backups = [];
    list.status.lastAutomaticAtMs = null;
    await render();
    expect(container.textContent).toContain(`还没有自动备份过，下次：${date(time + 100000)}`);
  });

  it("shows disabled without promising a retry", async () => {
    list.status.nextAutomaticAtMs = null;
    list.status.lastFailure = { atMs: time, reason: "空间不足" };
    await render();
    expect(container.textContent).toContain("自动备份已关闭");
    expect(container.textContent).not.toContain("重试");
  });

  it("shows a red failure reason, time and retry notice", async () => {
    list.status.lastFailure = { atMs: time, reason: "空间不足" };
    await render();
    expect(container.querySelector('[role="status"] .text-destructive')?.textContent)
      .toBe(`自动备份失败：空间不足 · ${date(time)}，稍后会重试`);
  });

  it("identifies the restore target and explains data loss and the safety backup", async () => {
    list.backups[0].displayName = "升级前";
    await render();
    const restore = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "恢复");
    await act(async () => restore!.click());
    expect(document.querySelector('[role="dialog"]')?.textContent)
      .toContain(`恢复“升级前”（${date(time)}）？这之后的改动都会丢失。恢复前会先备份当前数据。`);
  });

  it("identifies the delete target by type and time", async () => {
    await render();
    await act(async () => container.querySelectorAll<HTMLButtonElement>('[title="删除"]')[1].click());
    expect(document.querySelector('[role="dialog"]')?.textContent)
      .toContain(`删除“手动备份”（${date(time)}）？删除后无法找回。`);
  });

  it("provides backup copy and three visible model labels in every language", async () => {
    for (const locale of ["zh", "zh-TW", "en", "ja"]) {
      await act(async () => {
        await i18n.changeLanguage(locale);
        root.render(<ModelTestConfigPanel />);
      });
      for (const key of [
        ...kinds.map(kind => "kind." + kind), "schedule", "first", "disabled", "failed",
        "retainLabel", "retainHint", "confirmMessage", "deleteConfirmMessage", "listFailed",
      ]) {
        expect(i18n.getResource(locale, "translation", "settings.backupManager." + key)).toBeTruthy();
      }
      for (const app of ["claude", "codex", "gemini"]) {
        const label = container.querySelector(`label[for="health-${app}-model"]`)?.textContent;
        expect(label).toBe(i18n.getResource(locale, "translation", `streamCheck.${app}Model`));
        expect(label?.toLowerCase()).toContain(app);
      }
    }
  });
});
