import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { downloadBackup, importBackup } from "./backupFiles";

const CHUNK = 4;
const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const file = (size: number) => new File([new Uint8Array(size).fill(7)], "copy.tsbackup");

let calls: { method: string; url: string; body: unknown }[];
let answer: (call: { method: string; url: string; body: unknown }) => Response | Promise<Response>;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  calls = [];
  vi.stubGlobal("fetch", vi.fn(async (input: RequestInfo | URL, init: RequestInit = {}) => {
    const call = { method: init.method ?? "GET", url: String(input), body: init.body };
    calls.push(call);
    return answer(call);
  }));
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Lets retries and status polls run without waiting for them. */
async function finish<T>(work: Promise<T>): Promise<T> {
  let done = false;
  void work.catch(() => {}).then(() => { done = true; });
  while (!done) await vi.advanceTimersByTimeAsync(1000);
  return work;
}

describe("backup files", () => {
  it("sends the header once, then every piece in order, and waits for the check", async () => {
    let offset = 57;
    let polls = 0;
    let lost = true;
    answer = ({ method, url, body }) => {
      if (url === "/web-api/backup-imports") {
        return json({ importId: "one", offset, chunkBytes: CHUNK, phase: "receiving" });
      }
      if (method === "GET") {
        return json({ importId: "one", offset, chunkBytes: CHUNK, ...(++polls < 2
          ? { phase: "checking" } : { phase: "ready", backupId: "backup-1" }) });
      }
      const at = Number(new URL(url, "http://localhost").searchParams.get("offset"));
      if (at === offset) offset += (body as Blob).size;
      if (at === 61 && lost) {
        lost = false;
        throw new TypeError("connection lost");
      }
      return json({ importId: "one", offset, chunkBytes: CHUNK, phase: offset >= 67 ? "checking" : "receiving" });
    };
    const progress = vi.fn();
    const id = await finish(importBackup(file(67), "a password", new AbortController().signal, progress));
    expect(id).toBe("backup-1");
    const start = JSON.parse(calls[0].body as string);
    expect(start).toMatchObject({ password: "a password", size: 67 });
    expect(atob(start.header)).toHaveLength(57);
    expect(calls.slice(1, 5).map((call) => call.url.split("=")[1])).toEqual(["57", "61", "61", "65"]);
    expect(calls.every((call) => !call.url.includes("password"))).toBe(true);
    expect(progress).toHaveBeenLastCalledWith("checking");
    expect(calls.some((call) => call.method === "DELETE")).toBe(false);
  });

  it("does not repeat a refused piece and ends the import", async () => {
    answer = ({ method, url }) => {
      if (url === "/web-api/backup-imports") {
        return json({ importId: "one", offset: 57, chunkBytes: CHUNK, phase: "receiving" });
      }
      return method === "DELETE" ? new Response(null, { status: 204 })
        : json({ ok: false, error: "raw", code: "BACKUP_PASSWORD_OR_DAMAGED" }, 400);
    };
    await expect(finish(importBackup(file(67), "a password", new AbortController().signal, () => {})))
      .rejects.toThrow("The password is wrong or the file is damaged.");
    expect(calls.map((call) => call.method)).toEqual(["POST", "POST", "DELETE"]);
  });

  it("reports why a checked file was not accepted", async () => {
    answer = ({ url }) => json(url === "/web-api/backup-imports"
      ? { importId: "one", offset: 57, chunkBytes: CHUNK, phase: "receiving" }
      : { importId: "one", offset: 61, chunkBytes: CHUNK, phase: "failed", code: "BACKUP_OTHER_KEY", message: "raw" });
    await expect(finish(importBackup(file(61), "a password", new AbortController().signal, () => {})))
      .rejects.toThrow("uses a different TOKENSWITCH_CLIENT_ACCOUNTS_ENCRYPTION_KEY");
  });

  it("saves a complete download under the name the Client gave", async () => {
    const saved: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) {
      saved.push(this.download);
    });
    vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: () => "blob:x", revokeObjectURL: () => {} }));
    const headers = {
      "content-type": "application/octet-stream",
      "content-length": "4",
      "content-disposition": "attachment; filename=tokenswitch-backup-2026-12-31.tsbackup",
    };
    answer = () => new Response("data", { headers });
    await downloadBackup("backup 1", "a password", new AbortController().signal);
    expect(calls[0]).toMatchObject({ method: "POST", url: "/web-api/backups/backup%201/download" });
    expect(saved).toEqual(["tokenswitch-backup-2026-12-31.tsbackup"]);
    answer = () => new Response("dat", { headers });
    await expect(downloadBackup("backup 1", "a password", new AbortController().signal))
      .rejects.toThrow("The file is incomplete.");
    expect(saved).toHaveLength(1);
  });
});
