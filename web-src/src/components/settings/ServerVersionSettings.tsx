import { useQueryClient } from "@tanstack/react-query";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  Github,
  Globe,
  Loader2,
  Package,
  RefreshCw,
  Rocket,
  RotateCcw,
  X,
  XCircle,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { CopyButton, TechnicalInfo } from "./TechnicalInfo";
import { ServerUpgradePolicySettings } from "./ServerUpgradePolicySettings";
import { withErrorDetail } from "@/lib/providerErrors";
import { extractErrorMessage } from "@/utils/errorUtils";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Badge } from "@/components/ui/badge";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { cn } from "@/lib/utils";
import { settingsApi } from "@/lib/api";
import {
  abortableDelay,
  consumeAuthenticatedSse,
  isAbortError,
} from "@/lib/sse";
import {
  loadAdminVersionInfo,
  loadAdminRuntimeVersionInfo,
  loadBuildInfo,
  loadRuntimeVersionInfo,
  loadUpgradeStatus,
  pollReplacementAndReload,
  restartServerService,
  rollbackServerService,
  startServerUpgrade,
  type AdminVersionInfo,
  type BuildInfo,
} from "@/lib/server-legacy-api";
import { HttpResponseError, jsonFetch } from "@/lib/runtime";
import {
  useMarketWorkspaceQuery,
  type MarketWorkspaceView,
} from "@/lib/query/marketWorkspace";
import { useIsTenant } from "@/lib/workspaceScope";

const SERVER_OFFICIAL_WEBSITE = "https://tokenswitch.org";
const SERVER_GITHUB_URL = "https://github.com/Xiechengqi/tokenswitch-client";

type UpgradeLogLevel = "info" | "success" | "warn" | "error" | string;

interface UpgradeLogEntry {
  taskId?: string;
  step?: number;
  totalSteps?: number;
  level?: UpgradeLogLevel;
  message?: string;
  progress?: number | null;
  at?: string;
}

type UpgradeOutcome = "running" | "restarting" | "success" | "failed" | null;

type UpgradeDonePayload = {
  status?: string;
  restartPending?: boolean;
};

function upgradeLogsIndicateRestartScheduled(logs: UpgradeLogEntry[]): boolean {
  return logs.some((entry) => {
    if (normalizeUpgradeLogLevel(entry.level) === "error") return false;
    const message = (entry.message ?? "").toLowerCase();
    return (
      message.includes("restart helper scheduled") ||
      message.includes("restart scheduled") ||
      message.includes("process will restart")
    );
  });
}

function commitsMatch(left?: string | null, right?: string | null): boolean {
  const normalizedLeft = left?.trim().toLowerCase() ?? "";
  const normalizedRight = right?.trim().toLowerCase() ?? "";
  if (!normalizedLeft || !normalizedRight) return false;
  const prefixLength = Math.min(normalizedLeft.length, normalizedRight.length, 12);
  return (
    prefixLength >= 7 &&
    normalizedLeft.slice(0, prefixLength) ===
      normalizedRight.slice(0, prefixLength)
  );
}

function upgradeLogKey(entry: UpgradeLogEntry): string {
  return [
    entry.taskId ?? "",
    entry.at ?? "",
    entry.step ?? "",
    entry.level ?? "",
    entry.progress ?? "",
    entry.message ?? "",
  ].join("\u0000");
}

function buildUpgradeStreamParams(taskId: string): string {
  return new URLSearchParams({ taskId }).toString();
}

function formatVersionDetails(info: BuildInfo): string {
  return [
    `${info.name} ${info.version}`,
    `commit id: ${info.commitId}`,
    `commit short: ${info.commitShort}`,
    `commit message: ${info.commitMessage}`,
    `commit time: ${info.commitTime}`,
    `build time: ${info.buildTime}`,
    `target: ${info.target}`,
    `profile: ${info.profile}`,
    `rustc: ${info.rustcVersion}`,
    `dirty: ${info.dirty}`,
  ].join("\n");
}

function formatProcessUptime(totalSeconds: number): string {
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const hours = Math.floor(seconds / 3_600);
  const minutes = Math.floor((seconds % 3_600) / 60);
  const remainingSeconds = seconds % 60;
  return [hours, minutes, remainingSeconds]
    .map((value) => value.toString().padStart(2, "0"))
    .join(":");
}

function parseUpgradeLogEntry(raw: string): UpgradeLogEntry {
  try {
    return JSON.parse(raw) as UpgradeLogEntry;
  } catch {
    return { message: raw };
  }
}

function formatUpgradeLogTime(at?: string): string {
  if (!at) return "";
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString();
}

function normalizeUpgradeLogLevel(level?: UpgradeLogLevel): string {
  return (level || "info").toLowerCase();
}

function upgradeLogsIndicateHardFailure(logs: UpgradeLogEntry[]): boolean {
  return logs.some((entry) => {
    if (normalizeUpgradeLogLevel(entry.level) !== "error") {
      return false;
    }
    const message = (entry.message ?? "").toLowerCase();
    return (
      !message.includes("stream disconnected") &&
      !message.includes("日志流已断开")
    );
  });
}

function upgradeLogLevelClass(level?: UpgradeLogLevel): string {
  switch (normalizeUpgradeLogLevel(level)) {
    case "success":
      return "text-emerald-700 dark:text-emerald-300";
    case "warn":
      return "text-amber-700 dark:text-amber-300";
    case "error":
      return "text-red-700 dark:text-red-300";
    case "progress":
      return "text-sky-700 dark:text-sky-300";
    default:
      return "text-foreground/80";
  }
}

function upgradeLogBadgeClass(level?: UpgradeLogLevel): string {
  switch (normalizeUpgradeLogLevel(level)) {
    case "success":
      return "border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300";
    case "warn":
      return "border-amber-500/30 bg-amber-500/10 text-amber-800 dark:text-amber-300";
    case "error":
      return "border-red-500/30 bg-red-500/10 text-red-700 dark:text-red-300";
    case "progress":
      return "border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300";
    default:
      return "border-border bg-muted/60 text-muted-foreground";
  }
}

function computeUpgradeProgress(
  logs: UpgradeLogEntry[],
  outcome: UpgradeOutcome,
  active: boolean,
): number {
  if (outcome === "success") return 100;
  if (outcome === "restarting") {
    const base =
      logs.length > 0 ? computeUpgradeProgress(logs, "running", true) : 90;
    return Math.max(base, 95);
  }
  if (logs.length === 0) {
    return active ? 4 : 0;
  }
  const latest = logs[logs.length - 1];
  if (typeof latest.progress === "number") {
    return Math.max(0, Math.min(100, latest.progress));
  }
  if (latest.step && latest.totalSteps) {
    return Math.round((latest.step / latest.totalSteps) * 100);
  }
  return active ? 4 : 0;
}

function UpgradeLogRow({ entry }: { entry: UpgradeLogEntry }) {
  const level = normalizeUpgradeLogLevel(entry.level);
  const time = formatUpgradeLogTime(entry.at);
  const stepLabel =
    entry.step && entry.totalSteps ? `${entry.step}/${entry.totalSteps}` : null;

  return (
    <div className="group flex items-start gap-2 rounded-md px-2 py-1.5 transition-colors hover:bg-muted/40">
      <span className="w-16 shrink-0 pt-0.5 font-mono text-[10px] tabular-nums text-muted-foreground">
        {time || "--:--:--"}
      </span>
      <Badge
        variant="outline"
        className={cn(
          "h-5 shrink-0 px-1.5 py-0 text-[10px] font-semibold uppercase tracking-wide",
          upgradeLogBadgeClass(entry.level),
        )}
      >
        {level}
      </Badge>
      {stepLabel ? (
        <span className="shrink-0 pt-0.5 font-mono text-[10px] text-muted-foreground">
          {stepLabel}
        </span>
      ) : null}
      <p
        className={cn(
          "min-w-0 flex-1 break-all text-xs leading-5",
          upgradeLogLevelClass(entry.level),
        )}
      >
        {entry.message || ""}
      </p>
    </div>
  );
}

function shortId(info: { commitId?: string | null; commitShort?: string | null }) {
  return (info.commitId?.trim() || info.commitShort?.trim() || "--").slice(0, 8);
}

function localDate(time?: string) {
  if (!time) return "";
  const date = new Date(time);
  if (!Number.isFinite(date.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/**
 * Version card for both roles. A tenant runs the same restart / rollback /
 * upgrade commands, but cannot read the owner's upgrade log stream, so the
 * upgrade is followed through `/web-api/market/workspace` instead.
 */
export function ServerVersionSettings() {
  const { t } = useTranslation();
  const tenant = useIsTenant();
  const queries = useQueryClient();
  const mounted = useRef(false);
  const workspace = useMarketWorkspaceQuery(tenant);
  const tenantUpgradeRunning = workspace.data?.upgrade?.status === "running";
  const [checkError, setCheckError] = useState<string | null>(null);
  const [leaseChecked, setLeaseChecked] = useState(false);
  const [loadedVersion, setVersion] = useState<AdminVersionInfo | null>(null);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const readFailed = refreshError !== null;
  const version = readFailed ? null : loadedVersion;
  const info = version && !("build" in version) ? version : null;
  const build = version && "build" in version ? version.build : info;
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirmation, setConfirmation] = useState<{
    action: "upgrade" | "restart" | "rollback";
    count?: number;
  } | null>(null);
  const [upgradeLogOpen, setUpgradeLogOpen] = useState(false);
  const [upgradeLogs, setUpgradeLogs] = useState<UpgradeLogEntry[]>([]);
  const [upgradeOutcome, setUpgradeOutcome] = useState<UpgradeOutcome>(null);
  const [usingBuildInfoFallback, setUsingBuildInfoFallback] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [runtimeTickMs, setRuntimeTickMs] = useState(() => Date.now());
  const streamRef = useRef<AbortController | null>(null);
  const streamFinishedRef = useRef(false);
  const streamReconnectAttemptsRef = useRef(0);
  const restartWaitAnnouncedRef = useRef(false);
  const upgradeLogsRef = useRef<UpgradeLogEntry[]>([]);
  const upgradeLogKeysRef = useRef(new Set<string>());
  const logEndRef = useRef<HTMLDivElement | null>(null);
  const uptimeAnchorRef = useRef({ uptimeSecs: 0, capturedAtMs: Date.now() });

  const applyVersionInfo = useCallback((next: AdminVersionInfo) => {
    const capturedAtMs = Date.now();
    uptimeAnchorRef.current = {
      uptimeSecs: "uptimeSecs" in next ? next.uptimeSecs : 0,
      capturedAtMs,
    };
    setRuntimeTickMs(capturedAtMs);
    setVersion(next);
  }, []);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    setLoading(true);
    try {
      const localInfo = await loadAdminRuntimeVersionInfo(signal);
      if (signal?.aborted) return;
      setRefreshError(null);
      const cached = queries.getQueryData<AdminVersionInfo>(["adminVersion"]);
      // A local refresh normally has no release data. Keep a completed check
      // only for the same running build and prefer any newer server result.
      if (!("build" in localInfo) && cached && !("build" in cached) &&
          localInfo.commitId === cached.commitId && cached.latest?.commitId &&
          !localInfo.latest?.commitId && !localInfo.latest?.error && !localInfo.latest?.errorCode) {
        applyVersionInfo({ ...localInfo, latest: cached.latest });
      } else {
        applyVersionInfo(localInfo);
      }
      setUsingBuildInfoFallback(false);
    } catch (error) {
      if (signal?.aborted || isAbortError(error)) return;
      // A busy or unauthorized Client cannot be recovered by requesting
      // another endpoint over the very same tunnel.
      if (!(error instanceof HttpResponseError &&
          (error.status === 501 || error.code === "tokenswitch_web_invoke_unknown"))) {
        setRefreshError(extractErrorMessage(error));
        return;
      }
      try {
        const build = await loadBuildInfo();
        if (signal?.aborted) return;
        setRefreshError(null);
        applyVersionInfo({
          ...build,
          binaryPath: "",
          rollbackPath: "",
          rollbackAvailable: false,
          processId: 0,
          processInstanceId: "",
          uptimeSecs: 0,
          restartPending: false,
          upgradeCapable: false,
          service: {
            manager: "nohup",
            active: true,
          },
          latest: {
            binaryUrl: "",
            available: false,
            commitId: "",
            commitShort: "",
            updateAvailable: false,
          },
        });
        setUsingBuildInfoFallback(true);
      } catch (reason) {
        if (!signal?.aborted) setRefreshError(extractErrorMessage(reason));
      }
    } finally {
      if (!signal?.aborted) setLoading(false);
    }
  }, [applyVersionInfo, queries]);

  useEffect(() => {
    mounted.current = true;
    const cached = queries.getQueryData<AdminVersionInfo>(["adminVersion"]);
    if (cached) {
      applyVersionInfo(cached);
      setLoading(false);
    }
    const controller = new AbortController();
    void refresh(controller.signal);
    return () => {
      mounted.current = false;
      controller.abort();
      streamRef.current?.abort();
      streamRef.current = null;
    };
  }, [applyVersionInfo, queries, refresh]);

  useEffect(() => {
    if (!version) return;
    queries.setQueryData(["adminVersion"], version);
    if (!info?.processId) return;
    const timer = window.setInterval(() => setRuntimeTickMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [info, queries, version]);

  useEffect(() => {
    logEndRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [upgradeLogs, upgradeOutcome]);

  const processUptimeSecs = info
    ? uptimeAnchorRef.current.uptimeSecs +
      Math.max(
        0,
        Math.floor((runtimeTickMs - uptimeAnchorRef.current.capturedAtMs) / 1000),
      )
    : 0;

  const upgradeActive =
    busy === "upgrade" ||
    upgradeOutcome === "running" ||
    upgradeOutcome === "restarting";
  const upgradeRunning = busy === "upgrade" || upgradeOutcome === "running";

  const upgradeProgress = useMemo(
    () => computeUpgradeProgress(upgradeLogs, upgradeOutcome, upgradeActive),
    [upgradeLogs, upgradeOutcome, upgradeActive],
  );

  const latestStepLabel = useMemo(() => {
    const latest = upgradeLogs[upgradeLogs.length - 1];
    if (!latest?.step || !latest.totalSteps) return null;
    return t("settings.serverVersion.upgradeStep", {
      step: latest.step,
      total: latest.totalSteps,
    });
  }, [upgradeLogs, t]);

  const upgradeStatusMessage = useMemo(() => {
    if (upgradeOutcome === "restarting") {
      return t("settings.serverVersion.upgradeRestarting");
    }
    if (upgradeRunning) {
      return latestStepLabel || t("settings.serverVersion.upgradeRunning");
    }
    if (upgradeOutcome === "success") {
      return t("settings.serverVersion.upgradeSucceeded");
    }
    if (upgradeOutcome === "failed") {
      const lastError = [...upgradeLogs]
        .reverse()
        .find((entry) => normalizeUpgradeLogLevel(entry.level) === "error");
      return lastError?.message || t("settings.serverVersion.upgradeFailed");
    }
    return t("settings.serverVersion.waitingLogs");
  }, [latestStepLabel, t, upgradeLogs, upgradeOutcome, upgradeRunning]);

  const closeUpgradeStream = useCallback(() => {
    streamRef.current?.abort();
    streamRef.current = null;
  }, []);

  const appendUpgradeLog = useCallback((entry: UpgradeLogEntry) => {
    const key = upgradeLogKey(entry);
    if (upgradeLogKeysRef.current.has(key)) return;
    upgradeLogKeysRef.current.add(key);
    setUpgradeLogs((prev) => {
      const next = [...prev, entry];
      upgradeLogsRef.current = next;
      return next;
    });
  }, []);

  const applyUpgradeDone = useCallback(
    (payload: UpgradeDonePayload) => {
      if (streamFinishedRef.current) return;
      streamFinishedRef.current = true;
      closeUpgradeStream();
      setBusy(null);
      if (payload.status === "success") {
        setUpgradeOutcome("success");
        if (payload.restartPending) {
          toast.success(t("settings.serverVersion.upgradePendingRestart"));
          void refresh();
        } else {
          toast.success(t("settings.serverVersion.upgradeSucceeded"));
          const previous = {
            processId: info?.processId ?? 0,
            processInstanceId: info?.processInstanceId ?? "",
          };
          void pollReplacementAndReload(previous).then((replaced) => {
            if (!replaced) {
              toast.error(t("settings.serverVersion.restartNotObserved"));
              void refresh();
            }
          });
        }
        return;
      }
      if (payload.status === "failed") {
        setUpgradeOutcome("failed");
        toast.error(t("settings.serverVersion.upgradeFailed"));
        return;
      }
      void refresh();
    },
    [
      closeUpgradeStream,
      info?.processId,
      info?.processInstanceId,
      refresh,
      t,
    ],
  );

  const markUpgradeRestarting = useCallback(() => {
    if (streamFinishedRef.current || restartWaitAnnouncedRef.current) return;
    restartWaitAnnouncedRef.current = true;
    setBusy(null);
    setUpgradeOutcome("restarting");
    toast.success(t("settings.serverVersion.upgradeRestarting"));
  }, [t]);

  const resolveUpgradeAfterStreamLoss = useCallback(
    async (taskId: string, signal: AbortSignal) => {
      while (!signal.aborted) {
        const logs = upgradeLogsRef.current;
        try {
          const status = await loadUpgradeStatus(taskId);
          if (status.logs.length > 0) {
            setUpgradeLogs(status.logs);
            upgradeLogsRef.current = status.logs;
            upgradeLogKeysRef.current = new Set(status.logs.map(upgradeLogKey));
          }
          if (status.status === "success") {
            if (status.targetCommitId) {
              const build = await loadBuildInfo();
              if (!commitsMatch(build.commitId, status.targetCommitId)) {
                appendUpgradeLog({
                  taskId,
                  step: 7,
                  totalSteps: 7,
                  level: "error",
                  message: `replacement commit mismatch: expected ${status.targetCommitId}, got ${build.commitId}`,
                  progress: null,
                  at: new Date().toISOString(),
                });
                applyUpgradeDone({ status: "failed" });
                return;
              }
            }
            applyUpgradeDone({
              status: "success",
              restartPending: status.restartPending,
            });
            return;
          }
          if (status.status === "failed") {
            applyUpgradeDone({ status: "failed" });
            return;
          }
        } catch {
          if (upgradeLogsIndicateHardFailure(logs)) {
            applyUpgradeDone({ status: "failed" });
            return;
          }
          if (upgradeLogsIndicateRestartScheduled(logs)) {
            markUpgradeRestarting();
          }
        }
        await abortableDelay(2000, signal).catch(() => undefined);
      }
    },
    [appendUpgradeLog, applyUpgradeDone, markUpgradeRestarting],
  );

  const streamUpgrade = useCallback(
    (taskId: string) => {
      closeUpgradeStream();
      streamFinishedRef.current = false;
      streamReconnectAttemptsRef.current = 0;

      const controller = new AbortController();
      streamRef.current = controller;
      void (async () => {
        while (
          !controller.signal.aborted &&
          !streamFinishedRef.current &&
          streamReconnectAttemptsRef.current < 5
        ) {
          try {
            await consumeAuthenticatedSse(
              `/web-api/admin/upgrade/stream?${buildUpgradeStreamParams(taskId)}`,
              {
                signal: controller.signal,
                onEvent: (event) => {
                  if (event.event === "log") {
                    appendUpgradeLog(parseUpgradeLogEntry(event.data));
                  } else if (event.event === "done") {
                    try {
                      applyUpgradeDone(
                        JSON.parse(event.data) as UpgradeDonePayload,
                      );
                    } catch {
                      applyUpgradeDone({ status: "success" });
                    }
                  }
                },
              },
            );
            if (streamFinishedRef.current) return;
          } catch (error) {
            if (controller.signal.aborted || isAbortError(error)) return;
          }
          streamReconnectAttemptsRef.current += 1;
          await abortableDelay(
            400 * streamReconnectAttemptsRef.current,
            controller.signal,
          ).catch(() => undefined);
        }
        if (!controller.signal.aborted && !streamFinishedRef.current) {
          toast.warning(t("settings.serverVersion.streamDisconnected"));
          await resolveUpgradeAfterStreamLoss(taskId, controller.signal);
        }
      })();
    },
    [
      appendUpgradeLog,
      applyUpgradeDone,
      closeUpgradeStream,
      resolveUpgradeAfterStreamLoss,
      t,
    ],
  );

  // Tenant upgrades: poll the lease's task status, and reload once a new
  // process answers in case the restart lands before "success" is seen.
  const trackTenantUpgrade = useCallback(
    async (
      taskId: string,
      previous: { processId: number; processInstanceId: string },
      signal: AbortSignal,
    ) => {
      while (!signal.aborted && !streamFinishedRef.current) {
        await abortableDelay(2000, signal).catch(() => undefined);
        if (signal.aborted) return;
        try {
          const view = await jsonFetch<MarketWorkspaceView>(
            "/web-api/market/workspace",
            { signal },
          );
          const status =
            view.upgrade?.taskId === taskId ? view.upgrade.status : null;
          if (status === "success" || status === "failed") {
            applyUpgradeDone({ status });
            return;
          }
        } catch {
          // The Client may be restarting.
        }
        try {
          const runtime = await loadRuntimeVersionInfo();
          if (
            (runtime.processInstanceId &&
              previous.processInstanceId &&
              runtime.processInstanceId !== previous.processInstanceId) ||
            (runtime.processId > 0 &&
              previous.processId > 0 &&
              runtime.processId !== previous.processId)
          ) {
            window.location.reload();
            return;
          }
        } catch {
          // The Client may be restarting.
        }
      }
    },
    [applyUpgradeDone],
  );

  const handleUpgrade = useCallback(
    async (restartAfter: boolean) => {
      setConfirmation(null);
      setBusy("upgrade");
      setUpgradeLogs([]);
      upgradeLogsRef.current = [];
      upgradeLogKeysRef.current.clear();
      restartWaitAnnouncedRef.current = false;
      setUpgradeOutcome("running");
      setUpgradeLogOpen(true);
      try {
        // A tenant upgrade always restarts the Client (the backend ignores the flag).
        const { taskId } = await startServerUpgrade({
          restartAfter: tenant || restartAfter,
        });
        if (tenant) {
          closeUpgradeStream();
          streamFinishedRef.current = false;
          const controller = new AbortController();
          streamRef.current = controller;
          void trackTenantUpgrade(
            taskId,
            {
              processId: info?.processId ?? 0,
              processInstanceId: info?.processInstanceId ?? "",
            },
            controller.signal,
          );
        } else {
          streamUpgrade(taskId);
        }
      } catch (reason) {
        toast.error(reason instanceof Error ? reason.message : String(reason));
        setBusy(null);
        setUpgradeOutcome("failed");
      }
    },
    [
      closeUpgradeStream,
      info?.processId,
      info?.processInstanceId,
      streamUpgrade,
      tenant,
      trackTenantUpgrade,
    ],
  );

  const handleRestart = useCallback(async () => {
    setConfirmation(null);
    setBusy("restart");
    try {
      const runtime = await loadRuntimeVersionInfo();
      const previous = {
        processId: runtime.processId,
        processInstanceId: runtime.processInstanceId,
      };
      if (!previous.processInstanceId) {
        throw new Error(t("settings.serverVersion.restartNotObserved"));
      }
      await restartServerService();
      toast.success(t("settings.serverVersion.restartScheduled"));
      const replaced = await pollReplacementAndReload(previous);
      if (!replaced) {
        toast.error(t("settings.serverVersion.restartNotObserved"));
        setBusy(null);
        void refresh();
      }
    } catch (reason) {
      toast.error(reason instanceof Error ? reason.message : String(reason));
      setBusy(null);
    }
  }, [refresh, t]);

  const handleRollback = useCallback(async () => {
    setConfirmation(null);
    setBusy("rollback");
    try {
      const runtime = await loadRuntimeVersionInfo();
      const previous = {
        processId: runtime.processId,
        processInstanceId: runtime.processInstanceId,
      };
      if (!previous.processInstanceId) {
        throw new Error(t("settings.serverVersion.restartNotObserved"));
      }
      await rollbackServerService();
      toast.success(t("settings.serverVersion.rollbackScheduled"));
      const replaced = await pollReplacementAndReload(previous);
      if (!replaced) {
        toast.error(t("settings.serverVersion.restartNotObserved"));
        setBusy(null);
        void refresh();
      }
    } catch (reason) {
      toast.error(reason instanceof Error ? reason.message : String(reason));
      setBusy(null);
    }
  }, [refresh, t]);

  async function openConfirmation(action: "upgrade" | "restart" | "rollback") {
    // Open at once; the request count is filled in when the server answers.
    setConfirmation({ action });
    const latest = await loadAdminRuntimeVersionInfo().catch(() => undefined);
    if (latest?.activeRequests === undefined) return;
    setConfirmation((current) =>
      current?.action === action
        ? { ...current, count: latest.activeRequests }
        : current,
    );
  }

  const count = confirmation?.count;
  const warning = count && count > 0
    ? "\n" + t("settings.serverVersion.interruptionWarning", { count })
    : "";

  const restartPending = info?.restartPending ?? false;
  const rollbackAvailable = info?.rollbackAvailable ?? false;
  const current = build ? shortId(build) : t("settings.serverVersion.empty");
  const date = localDate(build?.commitTime);
  const latest = info?.latest;
  const running = tenantUpgradeRunning || upgradeActive;
  const failed = !readFailed && !restartPending && !running && (
    checkError !== null || !!latest?.error || !!latest?.errorCode || (!!latest?.commitId && !latest.available)
  );
  const canUpgrade = !restartPending && !running && !failed &&
    info?.upgradeCapable !== false && ((latest?.available && latest.updateAvailable) || leaseChecked);
  let status = "";
  if (upgradeOutcome === "restarting") {
    status = t("settings.serverVersion.upgradeRestarting");
  } else if (running) {
    status = t("settings.serverVersion.upgradeRunning");
  } else if (restartPending) {
    status = t("settings.serverVersion.upgradePendingRestart");
  } else if (failed) {
    status = checkError === null && latest?.errorCode === "github_network"
      ? t("settings.serverVersion.githubNetwork")
      : t("settings.checkUpdateFailed");
  } else if (leaseChecked) {
    status = t("settings.serverVersion.leaseCheck");
  } else if (latest?.commitId) {
    status = latest.updateAvailable
      ? t("settings.serverVersion.versionCardUpdateAvailable", { latest: shortId(latest) })
      : t("settings.serverVersion.versionCardUpToDate");
  }

  const details: string[] = [];
  if (readFailed) {
    details.push(withErrorDetail(t("settings.serverVersion.empty"), refreshError));
  } else if (build) {
    if (info?.processId) {
      details.push(
        `${t("settings.serverVersion.processId")}: ${info.processId}`,
        `${t("settings.serverVersion.processUptime")}: ${formatProcessUptime(processUptimeSecs)}`,
      );
    }
    details.push(formatVersionDetails(build));
    if (failed) details.push(withErrorDetail(status, checkError ?? latest?.error ?? ""));
  }
  const versionDetails = details.join("\n");

  const upgradeStatusVisual = useMemo(() => {
    if (upgradeOutcome === "restarting") {
      return {
        Icon: Loader2,
        spin: true,
        ring: "bg-amber-500/10 text-amber-800 dark:text-amber-400",
        bar: "bg-warning",
      };
    }
    if (upgradeRunning) {
      return {
        Icon: Loader2,
        spin: true,
        ring: "bg-sky-500/10 text-sky-700 dark:text-sky-400",
        bar: "bg-sky-600 dark:bg-sky-400",
      };
    }
    if (upgradeOutcome === "success") {
      return {
        Icon: CheckCircle2,
        spin: false,
        ring: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400",
        bar: "bg-success",
      };
    }
    if (upgradeOutcome === "failed") {
      return {
        Icon: XCircle,
        spin: false,
        ring: "bg-red-500/10 text-red-700 dark:text-red-400",
        bar: "bg-danger",
      };
    }
    return {
      Icon: Package,
      spin: false,
      ring: "bg-muted text-muted-foreground",
      bar: "bg-muted-foreground",
    };
  }, [upgradeOutcome, upgradeRunning]);

  const UpgradeStatusIcon = upgradeStatusVisual.Icon;

  const handleCheckUpdate = useCallback(async () => {
    if (busy || checkingUpdate) return;
    setCheckingUpdate(true);
    try {
      const adminInfo = await loadAdminVersionInfo();
      if (!mounted.current) return;
      applyVersionInfo(adminInfo);
      setUsingBuildInfoFallback(false);
      setRefreshError(null);

      const latest = "latest" in adminInfo ? adminInfo.latest : null;
      if (tenant && !latest) {
        setLeaseChecked(true);
        setCheckError(null);
      } else {
        setLeaseChecked(false);
        // Keep returned diagnostics on latest. An empty reply is a failed check too.
        const hasResult = latest?.error || latest?.errorCode || (latest?.commitId && latest.available);
        setCheckError(hasResult ? null : "");
      }
    } catch (reason) {
      if (mounted.current) setCheckError(extractErrorMessage(reason));
    } finally {
      setCheckingUpdate(false);
    }
  }, [applyVersionInfo, busy, checkingUpdate, tenant]);

  return (
    <>
      <section className="min-w-0 space-y-4 rounded-xl border border-border bg-card/50 p-4 [overflow-wrap:anywhere]">
        <div className="flex items-center gap-3">
          <Package className="h-5 w-5 shrink-0 text-sky-700 dark:text-sky-400" />
          <div className="min-w-0 space-y-1">
            <h3 className="text-sm font-medium">{t("settings.serverVersion.title")}</h3>
            <p role={readFailed ? "alert" : undefined} className="text-xs text-muted-foreground">
              {loading && !build && !readFailed ? t("common.loading") : date
                ? t("settings.serverVersion.currentDated", { date, current })
                : current}
            </p>
          </div>
        </div>
        {!readFailed && status && (
          <p role={failed ? "alert" : "status"} className={cn("text-sm", failed && "text-destructive")}>
            {status}
          </p>
        )}
        {info?.upgradeCapable === false && (
          <p className="text-xs text-amber-700 dark:text-amber-400">
            {usingBuildInfoFallback
              ? t("settings.serverVersion.adminFallbackHint")
              : t("settings.serverVersion.upgradeUnavailable")}
          </p>
        )}
        {readFailed ? (
          <Button size="sm" disabled={loading} onClick={() => void refresh()}>
            {t("common.retry")}
          </Button>
        ) : (
          <div className="flex flex-wrap items-center gap-2">
            {canUpgrade && (
              <Button size="sm" disabled={busy !== null || loading || checkingUpdate}
                onClick={() => void openConfirmation("upgrade")}>
                <Rocket className="h-4 w-4" />
                {t("settings.serverVersion.upgrade")}
              </Button>
            )}
            {!restartPending && !running && (
              <Button size="sm" variant={canUpgrade ? "outline" : "default"}
                disabled={loading || busy !== null || checkingUpdate} onClick={() => void handleCheckUpdate()}>
                {checkingUpdate ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
                {checkingUpdate ? t("settings.checking") : failed ? t("common.retry") : t("settings.checkForUpdates")}
              </Button>
            )}
            {info?.processInstanceId && (
              <Button variant={restartPending ? "default" : "outline"} size="sm" disabled={busy !== null || loading || running}
                onClick={() => void openConfirmation("restart")}>
                {busy === "restart" ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4" />}
                {t("settings.serverVersion.restart")}
              </Button>
            )}
            {rollbackAvailable && (
              <Button variant="outline" size="sm" disabled={busy !== null || running}
                onClick={() => void openConfirmation("rollback")}>
                {busy === "rollback" ? <Loader2 className="h-4 w-4 animate-spin" /> : <RotateCcw className="h-4 w-4" />}
                {t("settings.serverVersion.rollback")}
              </Button>
            )}
            <Button variant="ghost" size="sm" onClick={() => void settingsApi.openExternal(SERVER_OFFICIAL_WEBSITE)}>
              <Globe className="h-4 w-4" />
              {t("settings.officialWebsite")}
            </Button>
            <Button variant="ghost" size="sm" onClick={() => void settingsApi.openExternal(SERVER_GITHUB_URL)}>
              <Github className="h-4 w-4" />
              {t("settings.github")}
            </Button>
          </div>
        )}
        <ServerUpgradePolicySettings />
        <TechnicalInfo>
          <pre className="whitespace-pre-wrap break-all rounded-lg bg-muted/40 p-3 font-mono leading-relaxed text-foreground">
            {versionDetails || t("settings.serverVersion.empty")}
          </pre>
          {versionDetails && <CopyButton text={versionDetails} />}
        </TechnicalInfo>
      </section>

      <ConfirmDialog
        isOpen={confirmation?.action === "upgrade"}
        variant="info"
        title={t("settings.serverVersion.upgradeConfirmTitle")}
        message={t("settings.serverVersion.upgradeConfirmMessage") + warning}
        confirmText={t("settings.serverVersion.upgrade")}
        checkboxLabel={
          tenant ? undefined : t("settings.serverVersion.restartAfterUpgrade")
        }
        checkboxDefaultChecked
        onConfirm={handleUpgrade}
        onCancel={() => setConfirmation(null)}
      />

      <ConfirmDialog
        isOpen={confirmation?.action === "restart"}
        variant="info"
        title={t("settings.serverVersion.restartConfirmTitle")}
        message={t("settings.serverVersion.restartConfirmMessage") + warning}
        confirmText={t("settings.serverVersion.restart")}
        onConfirm={() => handleRestart()}
        onCancel={() => setConfirmation(null)}
      />

      <ConfirmDialog
        isOpen={confirmation?.action === "rollback"}
        variant="destructive"
        title={t("settings.serverVersion.rollbackConfirmTitle")}
        message={t("settings.serverVersion.rollbackConfirmMessage") + warning}
        confirmText={t("settings.serverVersion.rollback")}
        onConfirm={() => handleRollback()}
        onCancel={() => setConfirmation(null)}
      />

      <Dialog
        open={upgradeLogOpen}
        onOpenChange={(nextOpen) => {
          if (!nextOpen && busy === "upgrade") return;
          setUpgradeLogOpen(nextOpen);
        }}
      >
        <DialogContent
          zIndex="alert"
          className="max-w-2xl gap-0 overflow-hidden p-0"
        >
          <div className="relative">
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="absolute right-3 top-3 z-10 h-8 w-8 rounded-full"
              disabled={busy === "upgrade"}
              onClick={() => setUpgradeLogOpen(false)}
              aria-label={t("common.close")}
            >
              <X className="h-4 w-4" />
            </Button>

            <div className="border-b bg-muted/20 px-6 py-5 pr-14">
              <DialogHeader className="space-y-4 text-left">
                <div className="flex items-start gap-4">
                  <div
                    className={cn(
                      "flex h-11 w-11 shrink-0 items-center justify-center rounded-xl ring-1 ring-border/60",
                      upgradeStatusVisual.ring,
                    )}
                  >
                    <UpgradeStatusIcon
                      className={cn(
                        "h-5 w-5",
                        upgradeStatusVisual.spin && "animate-spin",
                      )}
                    />
                  </div>
                  <div className="min-w-0 flex-1 space-y-1">
                    <DialogTitle className="text-base">
                      {t("settings.serverVersion.upgradeLogTitle")}
                    </DialogTitle>
                    <DialogDescription className="text-sm leading-6">
                      {upgradeStatusMessage}
                    </DialogDescription>
                  </div>
                  <div className="shrink-0 text-right">
                    <div className="font-mono text-2xl font-semibold tabular-nums leading-none">
                      {upgradeProgress}%
                    </div>
                    {latestStepLabel ? (
                      <Badge variant="outline" className="mt-2 text-[10px]">
                        {latestStepLabel}
                      </Badge>
                    ) : null}
                  </div>
                </div>

                <div className="space-y-2">
                  <div className="h-2 overflow-hidden rounded-full bg-muted">
                    <div
                      className={cn(
                        "h-full rounded-full transition-all duration-500 ease-out",
                        upgradeStatusVisual.bar,
                        upgradeActive && upgradeProgress < 8
                          ? "animate-pulse"
                          : "",
                      )}
                      style={{
                        width: `${Math.max(upgradeProgress, upgradeActive ? 4 : 0)}%`,
                      }}
                    />
                  </div>
                </div>
              </DialogHeader>
            </div>

            <ScrollArea className="h-[min(24rem,52vh)]">
              <div className="space-y-0.5 p-3">
                {upgradeLogs.length > 0 ? (
                  upgradeLogs.map((entry, index) => (
                    <UpgradeLogRow
                      key={`${index}-${entry.at || entry.message || index}`}
                      entry={entry}
                    />
                  ))
                ) : (
                  <div className="flex min-h-40 items-center justify-center px-4 text-sm text-muted-foreground">
                    {upgradeActive ? (
                      <span className="inline-flex items-center gap-2">
                        <Loader2 className="h-4 w-4 animate-spin" />
                        {upgradeOutcome === "restarting"
                          ? t("settings.serverVersion.upgradeRestarting")
                          : t("settings.serverVersion.waitingLogs")}
                      </span>
                    ) : (
                      t("settings.serverVersion.waitingLogs")
                    )}
                  </div>
                )}
                <div ref={logEndRef} />
              </div>
            </ScrollArea>

            <div className="flex justify-end border-t bg-muted/10 px-6 py-3">
              <Button
                type="button"
                variant="outline"
                disabled={busy === "upgrade"}
                onClick={() => setUpgradeLogOpen(false)}
              >
                {t("common.close")}
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}
