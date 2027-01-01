import { responseError } from "./providerErrors";
import { apiFetch, httpResponseError, HttpResponseError, jsonFetch } from "./runtime";

/** A backup of another installation started a restart of this Client. */
export const CLIENT_MOVED_EVENT = "tokenswitch-client-moved";
export interface OtherInstallation {
  url?: string | null;
  ownerEmail?: string | null;
}

const HEADER_BYTES = 57;
const RETRIES = 5;

interface ImportStatus {
  importId: string;
  offset: number;
  chunkBytes: number;
  phase: "receiving" | "checking" | "ready" | "failed";
  backupId?: string;
  code?: string;
  message?: string;
}

export async function downloadBackup(id: string, password: string, signal: AbortSignal) {
  const response = await apiFetch(`/web-api/backups/${encodeURIComponent(id)}/download`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ password }),
    cache: "no-store",
    redirect: "error",
    signal,
  });
  if (!response.ok) {
    throw await responseError(response);
  }
  if (!response.headers.get("content-type")?.startsWith("application/octet-stream")) {
    throw httpResponseError({}, response.status);
  }
  const file = await response.blob();
  const size = response.headers.get("content-length");
  if (size && Number(size) !== file.size) {
    throw httpResponseError({ code: "BACKUP_INCOMPLETE" }, response.status);
  }
  const link = document.createElement("a");
  link.href = URL.createObjectURL(file);
  link.download =
    response.headers.get("content-disposition")?.match(/filename="?([\w.-]+)/)?.[1] ??
    "tokenswitch-backup.tsbackup";
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

function wait(ms: number, signal: AbortSignal) {
  return new Promise<void>((resolve, reject) => {
    const stop = () => {
      window.clearTimeout(timer);
      reject(signal.reason);
    };
    const timer = window.setTimeout(() => {
      signal.removeEventListener("abort", stop);
      resolve();
    }, ms);
    signal.addEventListener("abort", stop, { once: true });
  });
}

/** The Client ignores a repeated piece, so a lost answer is safe to retry. */
async function persistent<T>(request: () => Promise<T>, signal: AbortSignal): Promise<T> {
  for (let attempt = 1; ; attempt++) {
    try {
      return await request();
    } catch (error) {
      signal.throwIfAborted();
      const refused = error instanceof HttpResponseError && error.status < 500 && error.status !== 429;
      if (refused || attempt > RETRIES) throw error;
      await wait(attempt * 1000, signal);
    }
  }
}

/** Uploads a backup file in pieces and waits until the Client has checked it. */
export async function importBackup(
  file: File,
  password: string,
  signal: AbortSignal,
  onProgress: (percent: number | "checking") => void,
): Promise<string> {
  const header = new Uint8Array(await file.slice(0, HEADER_BYTES).arrayBuffer());
  let status = await jsonFetch<ImportStatus>("/web-api/backup-imports", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      password,
      size: file.size,
      header: btoa(String.fromCharCode(...header)),
    }),
    signal,
  });
  const path = `/web-api/backup-imports/${status.importId}`;
  try {
    while (status.phase === "receiving") {
      onProgress(Math.floor((status.offset / file.size) * 100));
      const { offset, chunkBytes } = status;
      status = await persistent(
        () =>
          jsonFetch<ImportStatus>(`${path}?offset=${offset}`, {
            method: "POST",
            headers: { "content-type": "application/octet-stream" },
            body: file.slice(offset, offset + chunkBytes),
            signal,
          }),
        signal,
      );
    }
    onProgress("checking");
    while (status.phase === "checking") {
      await wait(1000, signal);
      status = await persistent(() => jsonFetch<ImportStatus>(path, { signal }), signal);
    }
  } catch (error) {
    void apiFetch(path, { method: "DELETE" }).catch(() => {});
    throw error;
  }
  if (status.phase === "failed" || !status.backupId) {
    throw httpResponseError({ code: status.code, error: status.message }, 400);
  }
  return status.backupId;
}
