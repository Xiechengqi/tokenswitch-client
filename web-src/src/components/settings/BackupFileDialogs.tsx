import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { downloadBackup, importBackup } from "@/lib/backupFiles";
import { HttpResponseError } from "@/lib/runtime";

const MIN_PASSWORD_CHARS = 10;

function useFileError() {
  const { t } = useTranslation();
  return (error: unknown) => {
    if (!(error instanceof HttpResponseError)) return t("settings.backupManager.interrupted");
    return error.status === 403 && !error.code
      ? t("settings.backupManager.ownerOnly")
      : error.message;
  };
}

/** Aborts the running transfer when the dialog closes or the page leaves. */
function useTransfer() {
  const running = useRef<AbortController | null>(null);
  useEffect(() => () => running.current?.abort(), []);
  return running;
}

export function BackupDownloadDialog({
  backup,
  onClose,
  onDownloaded,
}: {
  backup: { id: string; name: string; time: string };
  onClose: () => void;
  onDownloaded: () => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const describe = useFileError();
  const running = useTransfer();
  const [password, setPassword] = useState("");
  const [again, setAgain] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    if (Array.from(password).length < MIN_PASSWORD_CHARS) {
      setError(t("settings.backupManager.errors.BACKUP_PASSWORD_LENGTH"));
      return;
    }
    if (password !== again) {
      setError(t("settings.backupManager.passwordMismatch"));
      return;
    }
    const transfer = new AbortController();
    running.current = transfer;
    setBusy(true);
    setError("");
    try {
      await downloadBackup(backup.id, password, transfer.signal);
      if (transfer.signal.aborted) return;
      toast.success(t("settings.backupManager.downloadSuccess"));
      onDownloaded();
      onClose();
    } catch (cause) {
      if (transfer.signal.aborted) return;
      setError(describe(cause));
      setBusy(false);
    }
  };

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        className="max-w-md"
        zIndex="alert"
        onInteractOutside={(event) => busy && event.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{t("settings.backupManager.downloadTitle")}</DialogTitle>
          <DialogDescription className="[overflow-wrap:anywhere]">
            {backup.name} · {backup.time}
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="contents">
          <div className="min-h-0 space-y-4 overflow-y-auto px-6 py-5">
            <p id={`${id}-hint`} className="text-sm">
              {t("settings.backupManager.downloadHint")}
            </p>
            <div className="space-y-2">
              <Label htmlFor={`${id}-password`}>{t("settings.backupManager.newPassword")}</Label>
              <Input
                id={`${id}-password`}
                type="password"
                autoComplete="new-password"
                aria-describedby={`${id}-hint`}
                autoFocus
                disabled={busy}
                value={password}
                onChange={(event) => setPassword(event.target.value)}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor={`${id}-again`}>{t("settings.backupManager.passwordAgain")}</Label>
              <Input
                id={`${id}-again`}
                type="password"
                autoComplete="new-password"
                disabled={busy}
                value={again}
                onChange={(event) => setAgain(event.target.value)}
              />
            </div>
            {error && (
              <p role="alert" className="text-sm text-destructive [overflow-wrap:anywhere]">
                {error}
              </p>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={busy || !password || !again}>
              {t(busy ? "settings.backupManager.downloading" : "settings.backupManager.download")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function BackupImportDialog({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: (backupId: string) => Promise<void>;
}) {
  const { t } = useTranslation();
  const id = useId();
  const describe = useFileError();
  const running = useTransfer();
  const [file, setFile] = useState<File | null>(null);
  const [password, setPassword] = useState("");
  const [progress, setProgress] = useState<number | "checking" | null>(null);
  const [error, setError] = useState("");
  const busy = progress !== null;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || !file) return;
    const transfer = new AbortController();
    running.current = transfer;
    setProgress(0);
    setError("");
    try {
      const backupId = await importBackup(file, password, transfer.signal, (next) => {
        if (!transfer.signal.aborted) setProgress(next);
      });
      if (transfer.signal.aborted) return;
      await onImported(backupId);
      onClose();
    } catch (cause) {
      if (transfer.signal.aborted) return;
      setError(describe(cause));
      setProgress(null);
    }
  };

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        className="max-w-md"
        zIndex="alert"
        onInteractOutside={(event) => busy && event.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{t("settings.backupManager.import")}</DialogTitle>
          <DialogDescription>{t("settings.backupManager.importHint")}</DialogDescription>
        </DialogHeader>
        <form onSubmit={submit} className="contents">
          <div className="min-h-0 space-y-4 overflow-y-auto px-6 py-5">
            <div className="space-y-2">
              <Label htmlFor={`${id}-file`}>{t("settings.backupManager.importFile")}</Label>
              <Input
                id={`${id}-file`}
                type="file"
                accept=".tsbackup"
                disabled={busy}
                onChange={(event) => setFile(event.target.files?.[0] ?? null)}
              />
            </div>
            <div className="space-y-2">
              <Label htmlFor={`${id}-password`}>{t("settings.backupManager.importPassword")}</Label>
              <Input
                id={`${id}-password`}
                type="password"
                autoComplete="off"
                disabled={busy}
                value={password}
                onChange={(event) => setPassword(event.target.value)}
              />
            </div>
            {busy && (
              <div className="space-y-2">
                <p role="status" className="text-sm text-muted-foreground">
                  {progress === "checking"
                    ? t("settings.backupManager.importChecking")
                    : t("settings.backupManager.importUploading", { percent: progress })}
                </p>
                <progress
                  className="h-2 w-full"
                  aria-label={t("settings.backupManager.import")}
                  max={100}
                  value={progress === "checking" ? undefined : progress}
                />
              </div>
            )}
            {error && (
              <p role="alert" className="text-sm text-destructive [overflow-wrap:anywhere]">
                {error}
              </p>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={busy || !file || !password}>
              {t("settings.backupManager.importStart")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
