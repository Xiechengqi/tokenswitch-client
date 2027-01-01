import { errorDetail } from "@/utils/errorUtils";
import { useEffect, useState } from "react";
import { Copy, Download, Loader2, Power, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogFooter,
} from "@/components/ui/dialog";
import { copyText } from "@/lib/clipboard";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { isRemoteWebMode } from "@/lib/api/auth";
import {
  CLIENT_STOPPING,
  cleanupStatus,
  downloadOwnerBackup,
  lifecycleRequest,
  type ClientAction,
  type ClientPlan,
  type ClientResult,
} from "@/lib/clientLifecycle";

function ResumeCommand() {
  const { t } = useTranslation();
  const command = "tokenswitch-client resume";
  return (
    <div className="grid gap-2 text-sm">
      <p>{t("lifecycle.resume")}</p>
      <div className="flex min-w-0 items-center gap-1 rounded-md border border-border-default bg-muted/50 px-3 py-1.5">
        <code
          className="min-w-0 flex-1 select-all break-words text-xs"
          dir="ltr"
        >
          {command}
        </code>
        <Button
          size="icon"
          variant="ghost"
          aria-label={t("common.copy")}
          onClick={() =>
            void copyText(command)
              .then(() => toast.success(t("common.copied")))
              .catch(() => toast.error(t("common.error")))
          }
        >
          <Copy className="size-4" />
        </Button>
      </div>
    </div>
  );
}

export function ClientLifecycleSettings() {
  const { t } = useTranslation();
  const scope = useWorkspaceScope();
  const [action, setAction] = useState<ClientAction>();
  if (scope.role !== "owner" || !scope.canManageProcess) return null;
  return (
    <section className="space-y-3 border-t border-border-default pt-5">
      <h3 className="text-sm font-semibold">{t("lifecycle.title")}</h3>
      <div className="divide-y divide-border-default rounded-lg border border-border-default px-4">
        {(["shutdown", "uninstall"] as const).map((key) => (
          <div
            key={key}
            className="flex items-center justify-between gap-3 py-4"
          >
            <div className="min-w-0 space-y-1">
              <div className="text-sm font-medium">
                {t(`lifecycle.${key}Title`)}
              </div>
              <p className="text-xs leading-5 text-muted-foreground">
                {t(`lifecycle.${key}Hint`)}
              </p>
            </div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className={
                key === "uninstall"
                  ? "shrink-0 border-red-300 text-red-600 hover:text-red-800 dark:text-red-400 dark:hover:text-red-300"
                  : "shrink-0"
              }
              onClick={() => setAction(key)}
            >
              {key === "shutdown" ? (
                <Power className="size-3.5" />
              ) : (
                <Trash2 className="size-3.5" />
              )}
              {t(`lifecycle.${key}`)}
            </Button>
          </div>
        ))}
      </div>
      {action && (
        <OperationDialog action={action} close={() => setAction(undefined)} />
      )}
    </section>
  );
}

function OperationDialog({
  action,
  close,
}: {
  action: ClientAction;
  close: () => void;
}) {
  const { t } = useTranslation();
  const { routerHome } = useWorkspaceScope();
  const [plan, setPlan] = useState<ClientPlan>();
  const [busy, setBusy] = useState<"backup" | "submit">();
  const [failure, setFailure] = useState("");
  const [confirmation, setConfirmation] = useState("");
  const [release, setRelease] = useState(false);
  const destructive = action === "uninstall";
  const ready =
    !!plan && !busy && (!destructive || confirmation.trim() === plan.label);
  const error = (reason: unknown) => {
    if (!(reason instanceof Error)) return t("common.error");
    if (reason.name === "client_rental_active") return t("lifecycle.rented");
    if (reason.name === "client_listed") return t("lifecycle.stopSales");
    if (errorDetail(reason).includes("Upgrade it first"))
      return t("lifecycle.upgrade");
    return reason.message;
  };
  useEffect(() => {
    const ctrl = new AbortController();
    lifecycleRequest<ClientPlan>("preview", { action }, ctrl.signal)
      .then((value) => {
        if (!ctrl.signal.aborted) setPlan(value);
      })
      .catch((e) => {
        if (!ctrl.signal.aborted) setFailure(error(e));
      });
    return () => ctrl.abort();
  }, [action]);
  async function backup() {
    setBusy("backup");
    setFailure("");
    try {
      await downloadOwnerBackup();
    } catch {
      setFailure(t("lease.backupFailed"));
    } finally {
      setBusy(undefined);
    }
  }
  async function submit() {
    if (!plan || !ready) return;
    setBusy("submit");
    setFailure("");
    try {
      const { operationId, label, revision, online, cleanupLocal } = plan;
      const result = await lifecycleRequest<ClientResult>(action, {
        action,
        confirmation: destructive ? confirmation.trim() : label,
        revision,
        operationId,
        online,
        cleanupLocal,
        release,
      });
      window.dispatchEvent(
        new CustomEvent(CLIENT_STOPPING, {
          detail: { ...result, label, action, home: routerHome },
        }),
      );
    } catch (e) {
      setBusy(undefined);
      setFailure(error(e));
    }
  }
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) close();
      }}
    >
      <DialogContent zIndex="top" className="w-[calc(100%-1rem)] rounded-lg">
        <DialogHeader>
          <DialogTitle className="break-all">
            {t(`lifecycle.${action}Title`)}
            {plan && ` · ${plan.label}`}
          </DialogTitle>
          <DialogDescription>
            {plan
              ? t("lifecycle.shares", { count: plan.shareCount })
              : failure
                ? t("lifecycle.unavailable")
                : t("common.loading")}
          </DialogDescription>
        </DialogHeader>
        <div className="grid min-w-0 gap-4 overflow-y-auto px-5 py-4 text-sm leading-6">
          {plan &&
            (destructive ? (
              <>
                <p className="rounded-md bg-red-50 p-3 text-red-800 dark:bg-red-950 dark:text-red-200">
                  {t("lifecycle.erase")}
                </p>
                <div className="grid justify-items-start gap-1">
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={!!busy}
                    onClick={() => void backup()}
                  >
                    {busy === "backup" ? (
                      <Loader2 className="size-4 animate-spin" />
                    ) : (
                      <Download className="size-4" />
                    )}
                    {t("lifecycle.backup")}
                  </Button>
                  <p className="text-xs leading-5 text-muted-foreground">
                    {t("lifecycle.backupHint")}
                  </p>
                </div>
                {plan.listed && <p>{t("lifecycle.listed")}</p>}
                <div className="space-y-1">
                  <label className="flex items-center gap-2 font-medium">
                    <Checkbox
                      className="focus-visible:ring-inset focus-visible:ring-offset-0"
                      checked={release}
                      disabled={!!busy}
                      onCheckedChange={(v) => setRelease(v === true)}
                    />
                    {t("lifecycle.release")}
                  </label>
                  <p className="text-xs leading-5 text-muted-foreground">
                    {t(release ? "lifecycle.releaseHint" : "lifecycle.keep")}
                  </p>
                </div>
                <label className="grid gap-1 break-words">
                  {t("lifecycle.confirm", { label: plan.label })}
                  <Input
                    autoComplete="off"
                    autoCapitalize="none"
                    spellCheck={false}
                    placeholder={plan.label}
                    value={confirmation}
                    disabled={!!busy}
                    onChange={(e) => setConfirmation(e.target.value)}
                    className="focus:ring-inset"
                  />
                </label>
              </>
            ) : (
              <>
                <p>{t("lifecycle.shutdownHint")}</p>
                <ResumeCommand />
              </>
            ))}
          {failure && (
            <p role="alert" className="break-words text-destructive">
              {failure}
            </p>
          )}
        </div>
        <DialogFooter>
          <Button variant="outline" disabled={!!busy} onClick={close}>
            {t("common.cancel")}
          </Button>
          <Button
            variant={destructive ? "destructive" : "outline"}
            disabled={!ready}
            onClick={() => void submit()}
          >
            {busy === "submit" && <Loader2 className="size-4 animate-spin" />}
            {t(
              destructive
                ? "lifecycle.confirmUninstall"
                : "lifecycle.confirmShutdown",
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function ClientStopResult({
  result,
  home,
}: {
  result: ClientResult;
  home?: string;
}) {
  const { t } = useTranslation();
  const [current, setCurrent] = useState(result);
  const shutdown = result.action === "shutdown";
  useEffect(() => {
    if (shutdown || !result.poll || !isRemoteWebMode()) return;
    const controller = new AbortController();
    let timer = 0;
    let attempts = 0;
    async function poll() {
      const value = await cleanupStatus(result, controller.signal).catch(
        () => undefined,
      );
      if (controller.signal.aborted) return;
      if (value) setCurrent(value);
      if (value?.cleanup === "completed" || value?.cleanup === "failed") return;
      if (++attempts > 45) {
        setCurrent((old) => ({ ...old, cleanup: "unknown" }));
        return;
      }
      timer = window.setTimeout(poll, 2000);
    }
    void poll();
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [result, shutdown]);
  const message = shutdown
    ? "lifecycle.stopping"
    : current.cleanup === "completed"
      ? "lifecycle.complete"
      : current.cleanup === "failed"
        ? "lifecycle.failed"
        : current.cleanup === "unknown" || !isRemoteWebMode()
          ? "lifecycle.unknown"
          : "lifecycle.cleaning";
  return (
    <main className="grid min-h-screen place-items-center bg-background p-5">
      <section className="grid w-full max-w-md gap-4 rounded-xl border border-border-default p-6 text-sm shadow-sm">
        <Power className="size-6 text-muted-foreground" />
        <h1 className="break-all text-lg font-semibold">{result.label}</h1>
        <p role="status">{t(message)}</p>
        {shutdown ? (
          <ResumeCommand />
        ) : (
          current.removal === "completed" && <p>{t("lifecycle.removed")}</p>
        )}
        {home && (
          <Button asChild variant="outline">
            <a href={home} target="_top" rel="noopener noreferrer">
              {t("lifecycle.home")}
            </a>
          </Button>
        )}
      </section>
    </main>
  );
}
