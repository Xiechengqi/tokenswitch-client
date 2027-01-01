import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { backupsApi, type BackupList } from "@/lib/api/settings";
import { CLIENT_MOVED_EVENT } from "@/lib/backupFiles";
import { HttpResponseError } from "@/lib/runtime";
import { workspaceMessages } from "@/lib/providerErrors";
import { ModelTestConfigPanel } from "@/components/usage/ModelTestConfigPanel";
import { BackupListSection } from "./BackupListSection";

const files = vi.hoisted(() => ({ downloadBackup: vi.fn(), importBackup: vi.fn() }));
vi.mock("@/lib/backupFiles", async (original) => ({
  ...(await original<typeof import("@/lib/backupFiles")>()),
  ...files,
}));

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
const kinds = ["automatic", "manual", "preRestore", "import", "other"] as const;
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
  files.downloadBackup.mockReset();
  files.importBackup.mockReset();
});

const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]');
const button = (label: string, scope: ParentNode = dialog()!) =>
  Array.from(scope.querySelectorAll("button")).find((item) => item.textContent === label)!;
const settle = () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 10)); });

async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function chooseFile(file: File) {
  const input = dialog()!.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: [file] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
}

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  client.clear();
  vi.restoreAllMocks();
});

describe("BackupListSection", () => {
  it.each([19, 20, 25])("uses only tab scrolling for %i backups and expands long lists", async count => {
    list.backups = Array.from({ length: count }, (_, i) => ({ ...list.backups[0], filename: "row-" + i }));
    list.status.automaticSpaceLimit = 2;
    await render();
    const rows = () => container.querySelectorAll('[title^="row-"]');
    expect(rows().length).toBe(count >= 20 ? 10 : count);
    expect(rows()[0].closest(".overflow-y-auto, .max-h-48")).toBeNull();
    expect(container.querySelector('[role="status"]')?.textContent).toContain("硬盘空间不足，自动备份只保留最新 2 份");
    const label = "显示全部（" + count + "）";
    if (count >= 20) {
      await act(async () => button(label, container).click());
      expect(rows()).toHaveLength(count);
      expect(rows()[count - 1].getAttribute("title")).toBe("row-" + (count - 1));
    }
    expect(button(label, container)).toBeUndefined();
  });

  it("shows localized milliseconds, names, all five kinds, sizes and full IDs", async () => {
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

  it("shows the actual retention count after a low-space cleanup", async () => {
    list.status.automaticSpaceLimit = 2;
    await render();
    expect(container.querySelector('[role="status"]')?.textContent)
      .toContain("硬盘空间不足，自动备份只保留最新 2 份");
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

  it("reminds only when no copy was downloaded within 30 days", async () => {
    const reminder = "备份只在这台机器上，下载一份存到别处";
    const day = 24 * 60 * 60 * 1000;
    await render();
    expect(container.textContent).toContain(reminder);
    list = { ...list, status: { ...list.status, lastDownloadAtMs: Date.now() - 29 * day } };
    await render();
    expect(container.textContent).not.toContain(reminder);
    list = { ...list, status: { ...list.status, lastDownloadAtMs: Date.now() - 31 * day } };
    await render();
    expect(container.textContent).toContain(reminder);
    expect(dialog()).toBeNull();
  });

  it("downloads only with a long password entered twice", async () => {
    files.downloadBackup.mockResolvedValue(undefined);
    vi.spyOn(backupsApi, "listDbBackups").mockResolvedValue(list);
    await render();
    await act(async () => container.querySelectorAll<HTMLButtonElement>('[title="下载"]')[1].click());
    expect(dialog()!.textContent).toContain("备份里有账号和密钥，用这个密码加密。忘了就打不开。");
    const [password, again] = dialog()!.querySelectorAll<HTMLInputElement>('input[type="password"]');
    await type(password, "short");
    await type(again, "short");
    await act(async () => button("下载").click());
    expect(dialog()!.querySelector('[role="alert"]')?.textContent).toBe("密码至少要 10 位。");
    await type(password, "long enough 1");
    await act(async () => button("下载").click());
    expect(dialog()!.querySelector('[role="alert"]')?.textContent).toBe("两次输入的密码不一样");
    expect(files.downloadBackup).not.toHaveBeenCalled();
    await type(again, "long enough 1");
    await act(async () => button("下载").click());
    await settle();
    expect(files.downloadBackup).toHaveBeenCalledWith("backup-manual", "long enough 1", expect.any(AbortSignal));
    expect(dialog()).toBeNull();
  });

  it.each(["下载", "上传"])("keeps a running transfer when clicking beside the dialog: %s", async (start) => {
    let signal!: AbortSignal;
    const run = (_id: unknown, _password: string, given: AbortSignal) => {
      signal = given;
      return new Promise<never>(() => {});
    };
    files.downloadBackup.mockImplementation(run);
    files.importBackup.mockImplementation(run);
    await render();
    if (start === "下载") {
      await act(async () => container.querySelector<HTMLButtonElement>('[title="下载"]')!.click());
    } else {
      await act(async () => button("从文件恢复", container).click());
      await chooseFile(new File(["data"], "copy.tsbackup"));
    }
    for (const input of dialog()!.querySelectorAll<HTMLInputElement>('input[type="password"]')) {
      await type(input, "long enough 1");
    }
    const outside = async () => {
      await settle();
      await act(async () => {
        const overlay = document.querySelector<HTMLElement>(".fixed.inset-0")!;
        overlay.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, button: 0 }));
        overlay.click();
      });
      await settle();
    };
    await act(async () => button(start).click());
    await outside();
    expect(dialog()).not.toBeNull();
    expect(signal.aborted).toBe(false);
    await act(async () => button("取消").click());
    expect(signal.aborted).toBe(true);
    // Before anything runs, a click beside the dialog closes it as usual.
    await act(async () => container.querySelector<HTMLButtonElement>('[title="下载"]')!.click());
    await outside();
    expect(dialog()).toBeNull();
  });

  it("explains who may download", async () => {
    files.downloadBackup.mockRejectedValue(new HttpResponseError("installation owner required", 403));
    await render();
    await act(async () => container.querySelector<HTMLButtonElement>('[title="下载"]')!.click());
    for (const input of dialog()!.querySelectorAll<HTMLInputElement>("input")) await type(input, "long enough 1");
    await act(async () => button("下载").click());
    await settle();
    expect(dialog()!.querySelector('[role="alert"]')?.textContent)
      .toBe("只有这台 Client 的所有者登录后才能下载或导入备份，出租期间也不行。");
  });

  it("imports another installation, asks for a stopped original and announces the move", async () => {
    const original = { url: "https://old.example.com", ownerEmail: "owner@example.com" };
    let finish!: (id: string) => void;
    files.importBackup.mockImplementation((_file, _password, _signal, progress) => {
      progress(42);
      return new Promise((resolve) => { finish = resolve; });
    });
    const imported = { ...list.backups[3], filename: "backup-new", otherInstallation: original };
    vi.spyOn(backupsApi, "listDbBackups").mockResolvedValue({ ...list, backups: [imported, ...list.backups] });
    const restore = vi.spyOn(backupsApi, "restoreDbBackup").mockResolvedValue({
      restored: { id: "backup-new", createdAtMs: time, files: [] }, restarting: original,
    });
    const moved = vi.fn();
    window.addEventListener(CLIENT_MOVED_EVENT, moved);
    await render();
    await act(async () => button("从文件恢复", container).click());
    const file = new File(["data"], "copy.tsbackup");
    await chooseFile(file);
    await type(dialog()!.querySelector<HTMLInputElement>('input[type="password"]')!, "long enough 1");
    await act(async () => button("上传").click());
    expect(files.importBackup.mock.calls[0].slice(0, 2)).toEqual([file, "long enough 1"]);
    expect(dialog()!.textContent).toContain("正在上传 42%");
    await act(async () => finish("backup-new"));
    await settle();
    expect(dialog()!.textContent).toContain("这台会变成原来那台，网址和分享都接过来");
    expect(dialog()!.textContent).toContain("先确认原来那台已经停了，两台同时开会互相挤掉线");
    expect(dialog()!.textContent).toContain(original.url);
    expect(button("恢复").disabled).toBe(true);
    await act(async () => dialog()!.querySelector<HTMLElement>('[role="checkbox"]')!.click());
    expect(button("恢复").disabled).toBe(false);
    await act(async () => button("恢复").click());
    await settle();
    expect(restore).toHaveBeenCalledWith("backup-new", true);
    expect(moved.mock.calls[0][0].detail).toEqual(original);
    window.removeEventListener(CLIENT_MOVED_EVENT, moved);
  });

  it("cancels the upload when the dialog closes and shows a refusal in place", async () => {
    let signal!: AbortSignal;
    files.importBackup.mockImplementationOnce((_file, _password, given) => {
      signal = given;
      return new Promise(() => {});
    });
    await render();
    const start = async () => {
      await act(async () => button("从文件恢复", container).click());
      await chooseFile(new File(["data"], "copy.tsbackup"));
      await type(dialog()!.querySelector<HTMLInputElement>('input[type="password"]')!, "wrong password");
      await act(async () => button("上传").click());
    };
    await start();
    await act(async () => button("取消").click());
    expect(signal.aborted).toBe(true);
    expect(dialog()).toBeNull();
    files.importBackup.mockRejectedValueOnce(
      new HttpResponseError("密码不对，或者文件坏了。", 400, { code: "BACKUP_PASSWORD_OR_DAMAGED" }));
    await start();
    await settle();
    expect(dialog()!.querySelector('[role="alert"]')?.textContent).toBe("密码不对，或者文件坏了。");
    expect(button("上传").disabled).toBe(false);
  });

  it("restores a backup of this installation without asking about another machine", async () => {
    const restore = vi.spyOn(backupsApi, "restoreDbBackup").mockResolvedValue({
      restored: { id: "backup-automatic", createdAtMs: time, files: [] },
    });
    vi.spyOn(backupsApi, "listDbBackups").mockResolvedValue(list);
    await render();
    await act(async () => button("恢复", container).click());
    expect(dialog()!.querySelector('[role="checkbox"]')).toBeNull();
    expect(dialog()!.textContent).not.toContain("原来那台");
    await act(async () => button("恢复").click());
    await settle();
    expect(restore).toHaveBeenCalledWith("backup-automatic", false);
  });

  it("retains a safe reason when multiple backup checks use the same code", async () => {
    list.status.lastRestoreFailure = { atMs: time, reason: "missing table", code: "BACKUP_CONTENT_INVALID" };
    await render();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("missing table");
  });

  it("shows why the last restore left the data alone", async () => {
    list.status.lastRestoreFailure = { atMs: time, reason: "空间不足" };
    await render();
    expect(container.querySelector('[role="alert"]')?.textContent)
      .toBe(`上次恢复没有成功，原来的数据没有改动：空间不足 · ${date(time)}`);
    list = { ...list, status: { ...list.status, lastRestoreFailure:
      { atMs: time, reason: "This Client is listed", code: "BACKUP_CLIENT_LISTED" } } };
    await render();
    expect(container.querySelector('[role="alert"]')?.textContent)
      .toContain("先从 Client 市场下架这台 Client，再恢复。");
  });

  it("provides backup copy and three visible model labels in every language", async () => {
    for (const locale of ["zh", "zh-TW", "en", "ja"]) {
      await act(async () => {
        await i18n.changeLanguage(locale);
        root.render(<ModelTestConfigPanel onDirtyChange={vi.fn()} />);
      });
      for (const key of [
        ...kinds.map(kind => "kind." + kind), "schedule", "first", "disabled", "failed",
        "retainLabel", "retainHint", "confirmMessage", "deleteConfirmMessage", "listFailed",
        ...Object.keys(i18n.getResource("zh", "translation", "settings.backupManager"))
          .filter((key) => key !== "databaseIntegrityWarning"),
        ...["title", "text", "account", "open", "failed"].map((key) => "moved." + key),
        ...Array.from(workspaceMessages.keys()).filter((code) => code.startsWith("BACKUP_"))
          .map((code) => "errors." + code),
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
