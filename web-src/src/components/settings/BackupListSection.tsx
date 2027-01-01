import { useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Pencil, RotateCcw, Check, X, DatabaseBackup, Download, Trash2, Upload } from "lucide-react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Button } from "@/components/ui/button";
import { BackupRows } from "./BackupRows";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { BackupEntry } from "@/lib/api/settings";
import { useBackupManager } from "@/hooks/useBackupManager";
import { CLIENT_MOVED_EVENT } from "@/lib/backupFiles";
import { httpResponseError } from "@/lib/providerErrors";
import { extractErrorMessage, safeErrorDetail } from "@/utils/errorUtils";
import { BackupDownloadDialog, BackupImportDialog } from "./BackupFileDialogs";

const DOWNLOAD_REMINDER_MS = 30 * 24 * 60 * 60 * 1000;

interface BackupListSectionProps {
  backupIntervalHours?: number;
  backupRetainCount?: number;
  onSettingsChange: (updates: {
    backupIntervalHours?: number;
    backupRetainCount?: number;
  }) => Promise<boolean>;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function BackupListSection({
  backupIntervalHours,
  backupRetainCount,
  onSettingsChange,
}: BackupListSectionProps) {
  const { t, i18n } = useTranslation();
  const formatDate = (value: string | number) => {
    const date = new Date(typeof value === "string" && /^\d+$/.test(value) ? Number(value) : value);
    return Number.isNaN(date.getTime()) ? "—" : date.toLocaleString(i18n.language);
  };
  const displayName = (entry: BackupEntry) =>
    entry.displayName || t(`settings.backupManager.kind.${entry.kind}`);
  const selection = (entry: BackupEntry) => ({
    name: displayName(entry),
    time: formatDate(entry.createdAt),
  });

  const {
    backups,
    status,
    refetch,
    isError,
    isLoading,
    create,
    isCreating,
    restore,
    isRestoring,
    rename,
    isRenaming,
    remove,
    isDeleting,
  } = useBackupManager();
  const [restoreTarget, setRestoreTarget] = useState<BackupEntry | null>(null);
  const [originalStopped, setOriginalStopped] = useState(false);
  const [downloadTarget, setDownloadTarget] = useState<BackupEntry | null>(null);
  const [importing, setImporting] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<BackupEntry | null>(null);
  const [editingFilename, setEditingFilename] = useState<string | null>(null);
  const [editValue, setEditValue] = useState("");

  const openRestore = (entry: BackupEntry) => {
    setOriginalStopped(false);
    setRestoreTarget(entry);
  };

  const handleRestore = async () => {
    if (!restoreTarget) return;
    try {
      const result = await restore({ filename: restoreTarget.filename, originalStopped });
      setRestoreTarget(null);
      if (result.restarting) {
        window.dispatchEvent(new CustomEvent(CLIENT_MOVED_EVENT, { detail: result.restarting }));
        return;
      }
      const safetyId = result.preRestore?.id;
      toast.success(
        t("settings.backupManager.restoreSuccess", {
          defaultValue: "Restore successful! Safety backup created",
        }),
        {
          description: safetyId
            ? `${t("settings.backupManager.safetyBackupId", { defaultValue: "Safety Backup ID" })}: ${safetyId}`
            : undefined,
          duration: 6000,
          closeButton: true,
        },
      );
    } catch (error) {
      const detail =
        extractErrorMessage(error) ||
        t("settings.backupManager.restoreFailed", {
          defaultValue: "Restore failed",
        });
      toast.error(detail);
    }
  };

  const handleStartRename = (entry: BackupEntry) => {
    setEditingFilename(entry.filename);
    setEditValue(entry.displayName ?? "");
  };

  const handleCancelRename = () => {
    setEditingFilename(null);
    setEditValue("");
  };

  const handleDelete = async () => {
    if (!deleteTarget) return;
    try {
      await remove(deleteTarget.filename);
      setDeleteTarget(null);
      toast.success(
        t("settings.backupManager.deleteSuccess", {
          defaultValue: "Backup deleted",
        }),
      );
    } catch (error) {
      const detail =
        extractErrorMessage(error) ||
        t("settings.backupManager.deleteFailed", {
          defaultValue: "Delete failed",
        });
      toast.error(detail);
    }
  };

  const handleConfirmRename = async () => {
    if (!editingFilename || !editValue.trim()) return;
    try {
      await rename({ oldFilename: editingFilename, newName: editValue.trim() });
      setEditingFilename(null);
      setEditValue("");
      toast.success(
        t("settings.backupManager.renameSuccess", {
          defaultValue: "Backup renamed",
        }),
      );
    } catch (error) {
      const detail =
        extractErrorMessage(error) ||
        t("settings.backupManager.renameFailed", {
          defaultValue: "Rename failed",
        });
      toast.error(detail);
    }
  };

  const savePolicy = async (updates: Parameters<typeof onSettingsChange>[0]) => {
    if (await onSettingsChange(updates)) await refetch();
  };
  const intervalValue = String(backupIntervalHours ?? 12);
  const retainValue = String(backupRetainCount ?? 3);
  const restoreFailure = status?.lastRestoreFailure;
  const downloadDue =
    !!status &&
    backups.length > 0 &&
    Date.now() - (status.lastDownloadAtMs ?? 0) > DOWNLOAD_REMINDER_MS;

  return (
    <div className="space-y-4">
      {/* Backup policy settings */}
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="space-y-2">
          <Label className="text-sm">
            {t("settings.backupManager.intervalLabel", {
              defaultValue: "Auto-backup Interval",
            })}
          </Label>
          <Select
            value={intervalValue}
            onValueChange={(v) =>
              savePolicy({ backupIntervalHours: Number(v) })
            }
          >
            <SelectTrigger className="h-9">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="0">
                {t("settings.backupManager.intervalDisabled", {
                  defaultValue: "Disabled",
                })}
              </SelectItem>
              <SelectItem value="6">
                {t("settings.backupManager.intervalHours", {
                  hours: 6,
                  defaultValue: "6 hours",
                })}
              </SelectItem>
              <SelectItem value="12">
                {t("settings.backupManager.intervalHours", {
                  hours: 12,
                  defaultValue: "12 hours",
                })}
              </SelectItem>
              <SelectItem value="24">
                {t("settings.backupManager.intervalHours", {
                  hours: 24,
                  defaultValue: "24 hours",
                })}
              </SelectItem>
              <SelectItem value="48">
                {t("settings.backupManager.intervalHours", {
                  hours: 48,
                  defaultValue: "48 hours",
                })}
              </SelectItem>
              <SelectItem value="168">
                {t("settings.backupManager.intervalDays", {
                  days: 7,
                  defaultValue: "7 days",
                })}
              </SelectItem>
            </SelectContent>
          </Select>
        </div>

        <div className="space-y-2">
          <Label className="text-sm">
            {t("settings.backupManager.retainLabel", {
              defaultValue: "Automatic backups to keep",
            })}
          </Label>
          <Select
            value={retainValue}
            onValueChange={(v) =>
              savePolicy({ backupRetainCount: Number(v) })
            }
          >
            <SelectTrigger className="h-9">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {[3, 5, 10, 15, 20, 30, 50].map((n) => (
                <SelectItem key={n} value={String(n)}>
                  {n}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <p className="text-xs text-muted-foreground">
            {t("settings.backupManager.retainHint")}
          </p>
        </div>
      </div>

      {status?.databaseIntegrityWarning && (
        <p role="alert" className="text-sm font-medium text-destructive">
          {t("settings.backupManager.databaseIntegrityWarning")}
        </p>
      )}
      {status && (
        <div className="text-xs text-muted-foreground [overflow-wrap:anywhere]" role="status">
          {status.nextAutomaticAtMs == null
            ? t("settings.backupManager.disabled")
            : status.lastAutomaticAtMs == null
              ? t("settings.backupManager.first", { next: formatDate(status.nextAutomaticAtMs) })
              : t("settings.backupManager.schedule", {
                  last: formatDate(status.lastAutomaticAtMs),
                  next: formatDate(status.nextAutomaticAtMs),
                })}
          {status.automaticSpaceLimit != null && (
            <p className="text-amber-700 dark:text-amber-300">
              {t("settings.backupManager.lowSpace", { count: status.automaticSpaceLimit })}
            </p>
          )}
          {status.nextAutomaticAtMs != null && status.lastFailure && (
            <p className="text-destructive">
              {t("settings.backupManager.failed", {
                reason: status.lastFailure.reason,
                time: formatDate(status.lastFailure.atMs),
              })}
            </p>
          )}
        </div>
      )}
      {restoreFailure && (
        <p role="alert" className="text-sm text-destructive [overflow-wrap:anywhere]">
          {t("settings.backupManager.restoreFailedAtStart", {
            reason: restoreFailure.code || !safeErrorDetail(restoreFailure.reason)
              ? httpResponseError({ code: restoreFailure.code, error: restoreFailure.reason }, 400).message
              : safeErrorDetail(restoreFailure.reason),
            time: formatDate(restoreFailure.atMs),
          })}
        </p>
      )}
      {downloadDue && (
        <p className="text-sm text-amber-700 dark:text-amber-300">
          {t("settings.backupManager.downloadReminder")}
        </p>
      )}
      {isError && <p className="text-sm text-destructive">{t("settings.backupManager.listFailed")}</p>}

      {/* Backup list */}
      <div>
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
          <h4 className="text-sm font-medium">
            {t("settings.backupManager.title", {
              defaultValue: "Database Backups",
            })}
          </h4>
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              className="h-7 px-2 text-xs"
              disabled={isRestoring}
              onClick={() => setImporting(true)}
            >
              <Upload className="h-3 w-3 mr-1" />
              {t("settings.backupManager.import")}
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-7 px-2 text-xs"
              disabled={isCreating || isRestoring}
              onClick={async () => {
                try {
                  await create();
                  toast.success(
                    t("settings.backupManager.createSuccess", {
                      defaultValue: "Backup created successfully",
                    }),
                  );
                } catch (error) {
                  const detail =
                    extractErrorMessage(error) ||
                    t("settings.backupManager.createFailed", {
                      defaultValue: "Backup failed",
                    });
                  toast.error(detail);
                }
              }}
            >
              <DatabaseBackup className="h-3 w-3 mr-1" />
              {isCreating
                ? t("settings.backupManager.creating", {
                    defaultValue: "Backing up...",
                  })
                : t("settings.backupManager.createBackup", {
                    defaultValue: "Backup Now",
                  })}
            </Button>
          </div>
        </div>

        {isLoading ? (
          <div className="text-sm text-muted-foreground py-2">
            {t("common.loading")}
          </div>
        ) : !isError && backups.length === 0 ? (
          <div className="text-sm text-muted-foreground py-2">
            {t("settings.backupManager.empty", {
              defaultValue: "No backups yet",
            })}
          </div>
        ) : (
          <BackupRows items={backups}>
            {(backup) => (
              <li
                key={backup.filename}
                className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between px-3 py-2 rounded-lg bg-muted/30 hover:bg-muted/50 transition-colors text-sm"
              >
                <div className="min-w-0 sm:flex-1">
                  {editingFilename === backup.filename ? (
                    <div className="flex items-center gap-1.5">
                      <Input
                        value={editValue}
                        onChange={(e) => setEditValue(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") handleConfirmRename();
                          if (e.key === "Escape") handleCancelRename();
                        }}
                        className="h-7 min-w-0 text-xs"
                        placeholder={t(
                          "settings.backupManager.namePlaceholder",
                          { defaultValue: "Enter new name" },
                        )}
                        autoFocus
                        disabled={isRenaming}
                      />
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-6 w-6 shrink-0"
                        onClick={handleConfirmRename}
                        disabled={isRenaming || !editValue.trim()}
                      >
                        <Check className="h-3.5 w-3.5" />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon"
                        className="h-6 w-6 shrink-0"
                        onClick={handleCancelRename}
                        disabled={isRenaming}
                      >
                        <X className="h-3.5 w-3.5" />
                      </Button>
                    </div>
                  ) : (
                    <>
                      <div className="font-medium [overflow-wrap:anywhere]" title={backup.filename}>
                        {displayName(backup)}
                      </div>
                      <div className="text-xs text-muted-foreground">
                        {backup.displayName && `${t(`settings.backupManager.kind.${backup.kind}`)} · `}
                        {formatDate(backup.createdAt)} &middot;{" "}
                        {formatBytes(backup.sizeBytes)}
                      </div>
                    </>
                  )}
                </div>
                {editingFilename !== backup.filename && (
                  <div className="flex flex-wrap items-center justify-end gap-1 shrink-0">
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7"
                      onClick={() => setDownloadTarget(backup)}
                      disabled={isRestoring || isDeleting}
                      title={t("settings.backupManager.download")}
                    >
                      <Download className="h-3 w-3" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7"
                      onClick={() => handleStartRename(backup)}
                      disabled={isRestoring || isRenaming || isDeleting}
                      title={t("settings.backupManager.rename", {
                        defaultValue: "Rename",
                      })}
                    >
                      <Pencil className="h-3 w-3" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon"
                      className="h-7 w-7 text-destructive hover:text-destructive"
                      onClick={() => setDeleteTarget(backup)}
                      disabled={isRestoring || isDeleting}
                      title={t("settings.backupManager.delete", {
                        defaultValue: "Delete",
                      })}
                    >
                      <Trash2 className="h-3 w-3" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2 text-xs"
                      disabled={isRestoring || isDeleting}
                      onClick={() => openRestore(backup)}
                    >
                      <RotateCcw className="h-3 w-3 mr-1" />
                      {isRestoring
                        ? t("settings.backupManager.restoring", {
                            defaultValue: "Restoring...",
                          })
                        : t("settings.backupManager.restore", {
                            defaultValue: "Restore",
                          })}
                    </Button>
                  </div>
                )}
              </li>
            )}
          </BackupRows>
        )}
      </div>

      {downloadTarget && (
        <BackupDownloadDialog
          backup={{ id: downloadTarget.filename, ...selection(downloadTarget) }}
          onClose={() => setDownloadTarget(null)}
          onDownloaded={() => void refetch()}
        />
      )}
      {importing && (
        <BackupImportDialog
          onClose={() => setImporting(false)}
          onImported={async (backupId) => {
            const entry = (await refetch()).data?.backups.find(
              (backup) => backup.filename === backupId,
            );
            if (entry) openRestore(entry);
          }}
        />
      )}

      {/* Restore Confirmation Dialog */}
      <Dialog
        open={!!restoreTarget}
        onOpenChange={(open) => !open && setRestoreTarget(null)}
      >
        <DialogContent className="max-w-md" zIndex="alert">
          <DialogHeader>
            <DialogTitle>
              {t("settings.backupManager.confirmTitle", {
                defaultValue: "Confirm Restore",
              })}
            </DialogTitle>
            <DialogDescription className="[overflow-wrap:anywhere]">
              {restoreTarget && t("settings.backupManager.confirmMessage", selection(restoreTarget))}
            </DialogDescription>
          </DialogHeader>
          {restoreTarget?.otherInstallation && (
            <div className="min-h-0 space-y-3 overflow-y-auto px-6 py-5 text-sm [overflow-wrap:anywhere]">
              <p>{t("settings.backupManager.becomesOriginal")}</p>
              {restoreTarget.otherInstallation.url && (
                <p className="text-muted-foreground">
                  {t("settings.backupManager.originalUrl", {
                    url: restoreTarget.otherInstallation.url,
                  })}
                </p>
              )}
              <p className="font-medium">{t("settings.backupManager.stopOriginalFirst")}</p>
              <div className="flex items-center gap-2">
                <Checkbox
                  id="backup-original-stopped"
                  checked={originalStopped}
                  onCheckedChange={(checked) => setOriginalStopped(checked === true)}
                  disabled={isRestoring}
                />
                <Label htmlFor="backup-original-stopped">
                  {t("settings.backupManager.originalStopped")}
                </Label>
              </div>
            </div>
          )}
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setRestoreTarget(null)}
              disabled={isRestoring}
            >
              {t("common.cancel", { defaultValue: "Cancel" })}
            </Button>
            <Button
              onClick={handleRestore}
              disabled={isRestoring || (!!restoreTarget?.otherInstallation && !originalStopped)}
            >
              {isRestoring
                ? t("settings.backupManager.restoring", {
                    defaultValue: "Restoring...",
                  })
                : t("settings.backupManager.restore", {
                    defaultValue: "Restore",
                  })}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Delete Confirmation Dialog */}
      <Dialog
        open={!!deleteTarget}
        onOpenChange={(open) => !open && setDeleteTarget(null)}
      >
        <DialogContent className="max-w-md" zIndex="alert">
          <DialogHeader>
            <DialogTitle>
              {t("settings.backupManager.deleteConfirmTitle", {
                defaultValue: "Confirm Delete",
              })}
            </DialogTitle>
            <DialogDescription className="[overflow-wrap:anywhere]">
              {deleteTarget && t("settings.backupManager.deleteConfirmMessage", selection(deleteTarget))}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setDeleteTarget(null)}
              disabled={isDeleting}
            >
              {t("common.cancel", { defaultValue: "Cancel" })}
            </Button>
            <Button
              variant="destructive"
              onClick={handleDelete}
              disabled={isDeleting}
            >
              {isDeleting
                ? t("settings.backupManager.deleting", {
                    defaultValue: "Deleting...",
                  })
                : t("settings.backupManager.delete", {
                    defaultValue: "Delete",
                  })}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
