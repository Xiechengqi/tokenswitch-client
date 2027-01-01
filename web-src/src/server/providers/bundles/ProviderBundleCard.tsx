import { useSettingsQuery } from "@/lib/query/queries";
import { getOauthQuotaRefreshIntervalMs } from "@/lib/query/oauthQuotaRefresh";
import { QuotaIntervalContext } from "@/utils/providerQuotaUi";
import { healthTarget, serviceTrouble } from "./serviceTrouble";
import { OpenAiApiSummary } from "./OpenAiApiAccount";
import { TenantPublishError } from "./TenantPublishError";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { savedModelSummary } from "./modelPolicySummary";
import { GripVertical, Link, Pencil, Share2, Stethoscope, Ellipsis } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { getShareConnectInfo, shareRecoveryError } from "@/lib/api/share";
import { shareLink } from "@/lib/shareConnection";
import { copyText } from "@/lib/clipboard";
import { AgentMark } from "@/components/AgentClientName";
import { agentClientDisplayName, clientSummary, PROTOCOL_NAMES } from "@/lib/agentClients";
import { useTranslation } from "react-i18next";
import { resolveBundleIcon } from "./bundleIcon";
import type { DraggableAttributes, DraggableSyntheticListeners } from "@dnd-kit/core";

import ClaudeOauthQuotaFooter from "@/components/ClaudeOauthQuotaFooter";
import CodeBuddyOauthQuotaFooter from "@/components/CodeBuddyOauthQuotaFooter";
import CodexOauthQuotaFooter from "@/components/CodexOauthQuotaFooter";
import CopilotQuotaFooter from "@/components/CopilotQuotaFooter";
import GeminiOauthQuotaFooter from "@/components/GeminiOauthQuotaFooter";
import ManagedOauthQuotaFooter from "@/components/ManagedOauthQuotaFooter";
import KiroOauthQuotaFooter from "@/components/KiroOauthQuotaFooter";
import OllamaQuotaFooter from "@/components/OllamaQuotaFooter";
import { ProviderIcon } from "@/components/ProviderIcon";
import CodingPlanQuotaFooter from "@/components/providers/CodingPlanQuotaFooter";
import { useModelTest } from "@/hooks/useModelTest";
import { useQueryClient } from "@tanstack/react-query";
import { usageKeys } from "@/lib/query/usage";
import { checkReason, healthAdvice, healthReason, serviceAdvice } from "@/components/providers/healthExplanation";
import type { ProviderHealth } from "@/types/proxy";
import { supportsModelTest } from "./bundleChecks";
import { ProviderHealthBadge } from "@/components/providers/ProviderHealthBadge";
import { ProviderShareStatusTag } from "@/components/providers/ProviderShareStatusTag";
import { Button } from "@/components/ui/button";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView, ProviderResource } from "@/lib/api/providers";
import type { ShareRecord } from "@/lib/api/share";
import { formatRelativeTime } from "@/components/SubscriptionQuotaFooter";
import { disabledTools, fmtInt, getLocaleFromLanguage, modelBlockAlert } from "@/components/usage/format";
import type { ShareFocus } from "./bundleShare";
import { isParallelBlock, type BlockedCaller, type ProviderBundleUsage, type UsageEntry } from "@/types/usage";
import { useProviderHealth } from "@/lib/query/providerHealth";
import { cn } from "@/lib/utils";
import { ShareAccess } from "@/components/share/ShareAccess";
import { getProviderQuotaSource } from "@/utils/providerMetaUtils";
import { formatLeaseRemaining } from "@/hooks/useLeaseCountdown";
import { formatShareExpiry, getProviderSharePhase, shareLimitStatus } from "@/utils/shareUtils";
import {
  bundleClientCoverage,
  isRetiredBundle,
  isRetiredCursorBundle,
  providerBundleDisplayTarget,
  providerBundlePrimaryResource,
  savedManagedAccount,
} from "./bundleCard";
import { BuddyCheckinControl } from "@/components/providers/forms/BuddyCheckinControl";

function useBundleHealth(bundle: ProviderBundleView, supplied?: ProviderHealth | null) {
  const { resource, app, id } = healthTarget(bundle);
  const { commands } = useWorkspaceScope();
  const allowed = !isRetiredBundle(bundle) && (!commands || commands.has("get_provider_health"));
  const { data } = useProviderHealth(allowed && supplied === undefined ? id : "", app);
  return { resource, health: supplied === undefined ? data : supplied ?? undefined };
}

function HealthBadge({ failing, health, onDiagnose }: {
  failing: boolean;
  health?: ProviderHealth;
  onDiagnose?: () => void;
}) {
  const { t } = useTranslation();
  if (!failing && !health) return null;
  const badge = failing ? (
    <span className="rounded-full bg-destructive/10 px-2 py-0.5 text-xs font-medium text-destructive">
      {t("usage.traffic.badge")}
    </span>
  ) : health && <ProviderHealthBadge health={health} />;
  return onDiagnose ? (
    <button type="button" onClick={onDiagnose} title={t("bundleActions.diagnostics")}>{badge}</button>
  ) : <>{badge}{!failing && health && healthReason(health, t)}</>;
}

export function BundleHealth({ bundle, usage, expired }: {
  bundle: ProviderBundleView;
  usage?: ProviderBundleUsage;
  expired?: boolean;
}) {
  const { health } = useBundleHealth(bundle);
  return expired ? null : <HealthBadge failing={!!serviceTrouble(bundle, expired, usage, health).failing.length} health={health} />;
}

function HealthNotice({ resource, health, name, onDiagnose }: {
  resource: ProviderResource;
  health: ProviderHealth;
  name: string;
  onDiagnose: () => void;
}) {
  const { t } = useTranslation();
  const { commands } = useWorkspaceScope();
  const { testProvider, isTesting } = useModelTest(resource.app);
  const id = resource.provider.id;
  const busy = isTesting(id);
  const pending = health.confirmation_pending;
  const failed = health.status === "unhealthy";
  const reason = healthReason(health, t);
  const canRun = (!commands || commands.has("model_test_provider")) && supportsModelTest(resource);
  return (
    <div role="status" className="space-y-1 text-xs text-muted-foreground [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1">
        {failed ? (
          <>
            <span className={cn("font-medium", pending ? "text-amber-700 dark:text-amber-400" : "text-destructive")}>
              {pending ? t("health.waiting", { reason }) : health.failure_reason === "unknown"
                ? reason : t("health.failed", { reason })}
            </span>
            {health.checked_at && <span>· {formatRelativeTime(Number(health.checked_at), Date.now(), t)}</span>}
          </>
        ) : <span>{t("health.notChecked")}</span>}
        {canRun && (
          <>·<button type="button" className="underline underline-offset-2 disabled:opacity-60"
            title={t("health.cost")} disabled={busy} onClick={() => void testProvider(id, name)}>
            {t(busy ? "health.running" : failed ? "health.retry" : "health.runNow")}
          </button></>
        )}
        {failed && (
          <>·<button type="button" className="underline underline-offset-2" onClick={onDiagnose}>
            {t("health.details")}
          </button></>
        )}
      </div>
      {failed && <p>{healthAdvice(health, resource, t)}</p>}
    </div>
  );
}

function StreakRetry({ resource, multiple, name }: {
  resource: ProviderResource;
  multiple: boolean;
  name: string;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const { testProvider, isTesting } = useModelTest(resource.app, "silent");
  const [failure, setFailure] = useState<ReturnType<typeof checkReason>>();
  const id = resource.provider.id;
  const busy = isTesting(id);
  async function retry() {
    const result = await testProvider(id, name);
    void client.invalidateQueries({ queryKey: usageKeys.home });
    if (result?.success) {
      setFailure(undefined);
      toast.success(multiple
        ? t("health.appRecovered", { app: t(`usage.appFilter.${resource.app}`) })
        : t("health.serviceRecovered"));
    } else {
      setFailure(checkReason(result?.errorCategory));
    }
  }
  return (
    <>
      {" · "}
      <button type="button" className="max-w-full text-xs font-normal text-muted-foreground underline underline-offset-2 disabled:opacity-60"
        title={t("health.cost")} disabled={busy} onClick={() => void retry()}>
        {t(busy ? "health.running" : "health.retry")}
      </button>
      {!busy && failure && <span className="block text-xs font-medium">
        {t("health.stillFailing", { reason: failure === "unknown" ? t("usage.traffic.unknown") : t(`usage.serviceFailure.${failure}`) })}
      </span>}
    </>
  );
}

function BundleQuotaSummary({ resource, onEditUsageKey }: { resource?: ProviderResource; onEditUsageKey?: () => void }) {
  if (!resource) return null;
  if (resource.profileId === "codex.openai_api_key" && resource.runtime && resource.credentialConfigured) {
    return <OpenAiApiSummary resource={resource} />;
  }
  const footer = quotaFooter(resource, onEditUsageKey);
  return footer && <QuotaSettings>{footer}</QuotaSettings>;
}

function QuotaSettings({ children }: { children: React.ReactNode }) {
  const { data } = useSettingsQuery();
  return (
    <QuotaIntervalContext.Provider value={getOauthQuotaRefreshIntervalMs(data)}>
      {children}
    </QuotaIntervalContext.Provider>
  );
}

function quotaFooter(resource: ProviderResource, onEditUsageKey?: () => void) {
  if (resource.runtime?.codingPlan) {
    return <CodingPlanQuotaFooter resource={resource} inline onEditUsageKey={onEditUsageKey} />;
  }
  const provider = resource.provider;
  const app = resource.app;
  const quotaSource = getProviderQuotaSource(provider, app);

  if (quotaSource === "copilot") {
    return <CopilotQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "codex_oauth") {
    return <CodexOauthQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "grok_oauth" || quotaSource === "kimi_code" || quotaSource === "devin_oauth") {
    return <ManagedOauthQuotaFooter authProvider={quotaSource} meta={provider.meta} inline />;
  }
  if (quotaSource === "claude_oauth") {
    return <ClaudeOauthQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "codebuddy_oauth" || quotaSource === "workbuddy_oauth") {
    return <CodeBuddyOauthQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "google_gemini_oauth") {
    return <GeminiOauthQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "kiro_oauth") {
    return <KiroOauthQuotaFooter meta={provider.meta} inline />;
  }
  if (quotaSource === "ollama_cloud" || resource.profileId?.endsWith(".ollama_device")) {
    return <OllamaQuotaFooter resource={resource} inline />;
  }
  return null;
}

interface ProviderBundleCardProps {
  health?: ProviderHealth | null;
  bundle: ProviderBundleView;
  usage?: ProviderBundleUsage;
  blockedCallers?: BlockedCaller[];
  onOpenUsage?: (entry: UsageEntry) => void;
  share?: ShareRecord;
  accounts: ManagedAuthAccount[];
  onDiagnose: () => void;
  onRepair?: () => void;
  onClients: () => void;
  onConnect?: () => void;
  onEdit?: () => void;
  onEditUsageKey?: () => void;
  onEditShare?: (field?: ShareFocus | "model") => void;
  onDuplicate: () => void;
  sharePending?: boolean;
  publishError?: { message: string; editAccount: boolean };
  shareActionDisabled?: boolean;
  onPrepareAccess: () => void;
  menuOpen?: boolean;
  onMenuChange?: (open: boolean) => void;
  onSwitch?: () => void;
  onDelete: () => void;
  dragHandleProps?: {
    attributes: DraggableAttributes;
    listeners: DraggableSyntheticListeners;
    isDragging: boolean;
  };
}

export function ProviderBundleCard({
  health: suppliedHealth,
  bundle,
  usage,
  blockedCallers,
  onOpenUsage,
  share,
  accounts,
  onConnect,
  onDiagnose,
  onRepair,
  onClients,
  onEdit,
  onEditUsageKey,
  onEditShare,
  onDuplicate,
  sharePending = false,
  publishError,
  shareActionDisabled = false,
  onPrepareAccess,
  menuOpen,
  onMenuChange,
  onSwitch,
  onDelete,
  dragHandleProps,
}: ProviderBundleCardProps) {
  const { t, i18n } = useTranslation();
  const { role, commands } = useWorkspaceScope();
  const tenant = role === "tenant";
  const canEdit = onEdit && (!commands || commands.has("upsert_provider_bundle"));
  const canRepair = canEdit && onRepair && (!commands || commands.has("auth_start_login"));
  const retired = isRetiredBundle(bundle);
  const primaryResource = providerBundlePrimaryResource(bundle);
  const { resource, health } = useBundleHealth(bundle, suppliedHealth);
  const bound = savedManagedAccount(bundle, accounts);
  const { expired, failing } = serviceTrouble(bundle, bound?.requiresReauthorization, usage, health);
  const metrics = usage?.metrics;
  const count = (n: number) => fmtInt(n, getLocaleFromLanguage(i18n.language));
  const openUsage = () => onOpenUsage?.({ bundleId: bundle.id, outcome: metrics?.failureCount ? "failed" : undefined });
  const buddy = bound?.buddy ? bound : undefined;
  const target = providerBundleDisplayTarget(bundle, accounts);
  let targetText =
    target.value ||
    t(
      target.kind === "oauth_account"
        ? "provider.oauthAccountResolving"
        : target.kind === "api_key_account"
          ? "provider.apiKeyAccountResolving"
          : "providerBundle.apiUrlUnavailable",
    );
  if (target.kind === "api_url" && target.value) {
    try {
      targetText = new URL(target.value).host || targetText;
    } catch {
      /* Custom endpoints */
    }
  }
  const adjustShare = !commands || commands.has("save_provider_bundle_share") ? onEditShare : undefined;
  const shareBlocks = !tenant && share && (!commands || commands.has("list_shares"))
    ? blockedCallers?.filter(row => row.shareId === share.id &&
        share.userGrants[row.userEmail]?.manager !== "routerShareMarket")
    : undefined;
  const modelAlert = shareBlocks && modelBlockAlert(t, shareBlocks);
  const tools = shareBlocks?.filter(row => row.reason === "capability_disabled" && row.active && row.operation && row.count >= 3);
  const tool = tools?.[0];
  const toolAlert = tool?.operation && tools && (tools.length === 1 ? {
    text: t("usage.blockAlert.capability_disabled", { email: tool.userEmail, tool: disabledTools(t, [tool.operation]), count: tool.count }),
    open: adjustShare && (() => adjustShare({ email: tool.userEmail, operation: tool.operation })),
  } : {
    text: t("usage.blockAlert.toolMultiple", {
      people: new Set(tools.map(row => row.userEmail)).size,
      count: tools.reduce((sum, row) => sum + row.count, 0),
    }),
    open: onOpenUsage && (() => onOpenUsage({ shareId: tool.shareId, failure: "capability_disabled" })),
  });
  const blocks = shareBlocks?.filter(row => row.active && (isParallelBlock(row.reason) ? row.count >= 3 && row.limit != null :
    ["user_exhausted", "user_expired", "unauthorized", "owner_only", "app_not_allowed"].includes(row.reason)));
  const first = blocks?.[0];
  const blocked = first && blocks && share && {
    text: blocks.length > 1
      ? t("usage.blockAlert.multiple", { people: new Set(blocks.map(row => row.userEmail)).size, count: blocks.reduce((n, row) => n + row.count, 0) })
      : t(`usage.blockAlert.${first.reason}`, { email: first.userEmail, limit: first.limit, count: first.count }),
    open: blocks.length > 1
      ? onOpenUsage && (() => onOpenUsage({ shareId: share.id, failure: "blocked" }))
      : adjustShare && (() => adjustShare(first.reason === "share_parallel_limit" ? "parallel" :
          first.reason === "owner_only" ? "ownerOnly" :
          first.reason === "unauthorized" ? "addUser" : { email: first.userEmail })),
  };
  const limits = shareLimitStatus(share);
  const warnings = [
    limits.remainingPercent != null && {
      field: "quota" as const,
      text: t(limits.remainingPercent ? "shareLimits.remaining" : "shareLimits.lessOne", { percent: limits.remainingPercent }),
    },
    limits.remainingSeconds && {
      field: "expiry" as const,
      text: formatLeaseRemaining(t, limits.remainingSeconds, "shareLimits"),
    },
  ];
  const sharePhase = getProviderSharePhase(share);
  const isSharing = sharePhase === "sharing";
  const canPrepare = !share || share.status === "paused";
  const syncing = share?.routerSync?.status === "pending";
  const disabled = sharePending || shareActionDisabled;
  const compactModelSummary = savedModelSummary(bundle, t);
  if (retired) {
    return (
      <article className="flex flex-wrap items-center justify-between gap-3 rounded-lg border p-4">
        <div>
          <h2 className="font-semibold">{bundle.name}</h2>
          <p className="text-sm text-muted-foreground">
            {t(isRetiredCursorBundle(bundle) ? "cursorRetirement.status" : "providerRetirement.status")}
          </p>
        </div>
        <div className="flex gap-2">
          <Button variant="outline" onClick={onEdit}>
            {t(isRetiredCursorBundle(bundle) ? "cursorRetirement.preview" : "providerRetirement.details")}
          </Button>
          <Button variant="ghost" onClick={onDelete}>
            {t("common.delete")}
          </Button>
        </div>
      </article>
    );
  }

  return (
    <article
      className={cn(
        "group relative overflow-hidden rounded-xl border bg-card p-4 text-card-foreground transition-all duration-300",
        "border-border hover:border-border-active hover:shadow-sm",
        dragHandleProps?.isDragging && "z-10 scale-[1.01] cursor-grabbing border-primary shadow-lg",
      )}
    >
      <div className="relative flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {dragHandleProps ? (
            <button
              type="button"
              className={cn(
                "-ml-1.5 flex shrink-0 cursor-grab items-center justify-center p-1.5 text-muted-foreground transition-colors hover:text-foreground active:cursor-grabbing",
                dragHandleProps.isDragging && "cursor-grabbing",
              )}
              aria-label={t("provider.dragHandle", {
                defaultValue: "拖拽排序",
              })}
              {...dragHandleProps.attributes}
              {...dragHandleProps.listeners}
            >
              <GripVertical className="h-4 w-4" />
            </button>
          ) : null}
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted transition-transform duration-300 group-hover:scale-105">
            <ProviderIcon
              icon={resolveBundleIcon(bundle.familyId, bundle.icon)}
              name={bundle.name}
              color={bundle.iconColor}
              size={20}
              showFallback
            />
          </div>

          <div className="min-w-0 flex-1 space-y-1">
            <div className="flex min-h-7 pr-9 md:pr-0 min-w-0 flex-wrap items-center gap-2">
              <h2 className="max-w-full truncate text-base font-semibold leading-none" title={bundle.name}>{bundle.name}</h2>
              {share ? (
                onEditShare ? (
                  <button
                    type="button"
                    className="inline-flex"
                    title={t("providerBundle.editShare", {
                      defaultValue: "接入与授权",
                    })}
                    onClick={() => onEditShare()}
                  >
                    <ProviderShareStatusTag share={share} />
                  </button>
                ) : (
                  <ProviderShareStatusTag share={share} />
                )
              ) : null}
              {!expired && <HealthBadge failing={!!failing.length} health={health} onDiagnose={onDiagnose} />}
            </div>
            {target.kind === "api_url" && target.value && /^https?:\/\//i.test(target.value) ? (
              <a
                className="block truncate text-sm text-blue-600 hover:underline dark:text-blue-400"
                title={target.value}
                href={target.value}
                target="_blank"
                rel="noopener noreferrer"
              >
                {targetText}
              </a>
            ) : (
              <p className="truncate text-sm text-foreground/80" title={targetText}>
                {targetText}
              </p>
            )}
            {limits.exhausted && (
              <p role="status" className="break-words text-sm font-semibold text-destructive">
                {t("shareLimits.stoppedQuota")}{limits.limit != null && <> · {t("shareLimits.total", { used: count(limits.used), limit: count(limits.limit) })}</>}
              </p>
            )}
            {limits.expired && (
              <p role="status" className="break-words text-sm font-semibold text-destructive">
                {t("shareLimits.stoppedExpiry", { date: Number.isFinite(limits.expiry) ? formatShareExpiry(limits.expiry, i18n.language) : "" })}
              </p>
            )}
            {warnings.map(warning => warning && (adjustShare ? (
              <button key={warning.field} type="button" className="block max-w-full text-left text-sm font-medium text-amber-700 hover:underline dark:text-amber-400"
                onClick={() => adjustShare(warning.field)}>{warning.text}</button>
            ) : <p key={warning.field} className="text-sm font-medium text-amber-700 dark:text-amber-400">{warning.text}</p>))}
            {toolAlert && (toolAlert.open ? (
              <button type="button" onClick={toolAlert.open}
                className="block max-w-full text-left text-sm font-medium text-amber-700 hover:underline dark:text-amber-400 [overflow-wrap:anywhere]">{toolAlert.text}</button>
            ) : <p className="text-sm font-medium text-amber-700 dark:text-amber-400 [overflow-wrap:anywhere]">{toolAlert.text}</p>)}
            {modelAlert && (canEdit && onEditShare ? (
              <button type="button" onClick={() => onEditShare("model")}
                className="block max-w-full text-left text-sm font-medium text-amber-700 hover:underline dark:text-amber-400 [overflow-wrap:anywhere]">{modelAlert}</button>
            ) : <p className="text-sm font-medium text-amber-700 dark:text-amber-400 [overflow-wrap:anywhere]">{modelAlert}</p>)}
            {blocked && (blocked.open ? (
              <button type="button" className="block max-w-full text-left text-sm font-medium text-amber-700 hover:underline dark:text-amber-400 [overflow-wrap:anywhere]"
                onClick={blocked.open}>{blocked.text}</button>
            ) : <p className="text-sm font-medium text-amber-700 dark:text-amber-400 [overflow-wrap:anywhere]">{blocked.text}</p>)}
            {publishError && !onConnect && (!tenant || publishError.editAccount) ? (
              <div role="alert" className="space-y-1 text-sm text-destructive [overflow-wrap:anywhere]">
                <p>{publishError.message}</p>
                {publishError.editAccount && canEdit && !expired && (
                  <Button size="sm" variant="outline" onClick={onRepair} disabled={disabled}>
                    {t("operationError.editAccount")}
                  </Button>
                )}
              </div>
            ) : shareRecoveryError(share?.routerSync?.code) ? null : !limits.stopped && tenant && !onConnect && (publishError || syncing || share?.routerSync?.status === "rejected") ? (
              <TenantPublishError detail={publishError?.message || share?.routerSync?.message || share?.routerSync?.code}
                disabled={disabled} retry={onPrepareAccess} />
            ) : !tenant && share?.routerSync?.status === "rejected" && (
              <p className="break-words text-xs text-destructive">
                {share.routerSync.message || share.routerSync.code || t("connection.unavailable")}
              </p>
            )}
            {metrics && metrics.requestCount > 0 && (
              <button type="button" onClick={openUsage}
                className="block max-w-full break-words text-left text-xs text-muted-foreground hover:underline">
                {t("usage.traffic.requests", { total: count(metrics.requestCount) })}
                {" · "}
                {metrics.failureCount > 0
                  ? t("usage.traffic.failures", { total: count(metrics.failureCount) })
                  : metrics.pendingCount > 0
                    ? t("usage.traffic.pending", { total: count(metrics.pendingCount) })
                    : t("usage.traffic.success")}
              </button>
            )}
            {failing.map(({ app, failing: streak }) => streak && (
              <p key={app} role="status" className="text-sm font-semibold text-destructive [overflow-wrap:anywhere]">
                {bundle.enabledApps.length > 1 && `${t(`usage.appFilter.${app}`)} · `}
                {t("usage.traffic.streak", { total: count(streak.count), reason: streak.reason === "unknown" ? t("usage.traffic.unknown") : t(`usage.serviceFailure.${streak.reason}`) })}
                {" · "}{formatRelativeTime(streak.lastAtMs, Date.now(), t)}{" · "}
                <button type="button" onClick={() => onOpenUsage?.({
                  bundleId: bundle.id, app, outcome: "failed",
                  failure: streak.reason === "unknown" || streak.reason === "response" ? streak.reason : undefined,
                })} className="underline underline-offset-2">
                  {t("usage.traffic.view")}
                </button>
                {(!commands || commands.has("model_test_provider")) && bundle.surfaces[app] &&
                  supportsModelTest(bundle.surfaces[app]) && (resource?.app !== app || health?.probe_support !== "unsupported") && (
                    <StreakRetry key={streak.sinceMs} resource={bundle.surfaces[app]}
                      multiple={bundle.enabledApps.length > 1} name={bundle.name} />
                  )}
                <span className="block text-xs font-normal leading-relaxed text-muted-foreground">
                  {streak.reason === "unknown" ? t("usage.requestAdvice.unknown")
                    : serviceAdvice(streak.reason, bundle.surfaces[app] ?? {}, t)}
                </span>
              </p>
            ))}
            {!expired && !failing.length && resource && health?.probe_support === "supported" &&
              (health.status === "unhealthy" || health.status === "unknown") && (
                <HealthNotice resource={resource} health={health} name={bundle.name} onDiagnose={onDiagnose} />
              )}
            {expired && (
              <p role="status" className="text-sm font-semibold text-destructive">
                {t("accountRepair.stopped")}
              </p>
            )}
            {onSwitch && (expired || failing.length > 0) && (
              <button type="button" className="text-sm font-medium text-primary underline underline-offset-2" onClick={onSwitch}>
                {t("switchService.rescue")}
              </button>
            )}
            {((buddy?.provider === "workbuddy_oauth" && buddy.buddy?.site === "cn")
              || (buddy?.provider === "codebuddy_oauth" && buddy.buddy?.site === "intl" && buddy.buddy.checkinSupported)) && (
              <BuddyCheckinControl account={buddy} />
            )}
            {compactModelSummary ? (
              <p className="break-all text-xs text-muted-foreground md:truncate" title={compactModelSummary}>
                {compactModelSummary}
              </p>
            ) : null}
            {share && <ShareAccess share={share} />}
            <AgentLogos coverage={bundleClientCoverage(bundle, accounts)} onOpen={onClients} />
          </div>
        </div>

        <div className="flex w-full min-w-0 flex-col gap-2 md:ml-auto md:w-auto md:max-w-[48%]">
          <div className="flex empty:hidden min-w-0 max-w-full flex-wrap items-center justify-end gap-x-1 gap-y-1">
            {!expired && <BundleQuotaSummary resource={primaryResource} onEditUsageKey={canEdit ? onEditUsageKey : undefined} />}
          </div>

          <div className="flex min-w-0 flex-wrap items-center justify-end gap-2 [&>button:not(:last-child)]:max-md:flex-1">
            {limits.stopped ? (
              adjustShare && <Button size="sm" disabled={disabled}
                onClick={() => adjustShare(limits.exhausted ? "quota" : "expiry")}>
                {t(limits.exhausted ? "shareLimits.adjust" : "shareLimits.extend")}
              </Button>
            ) : expired ? (
              canRepair && <Button size="sm" onClick={onRepair}>{t("accountRepair.login")}</Button>
            ) : isSharing && onConnect ? (
              <Button size="sm" disabled={disabled} onClick={onConnect}>
                <Link className="size-4" />
                {t("connection.connect")}
              </Button>
            ) : (
              <>
                <Button
                  size="sm"
                  disabled={disabled}
                  onClick={canPrepare && !syncing ? onPrepareAccess : () => onEditShare?.()}
                >
                  <Share2 className="size-4" />
                  {t(
                    sharePending
                      ? "common.loading"
                      : syncing
                        ? "bundleActions.sync"
                        : !canPrepare
                          ? "bundleActions.fix"
                          : share
                            ? "bundleActions.resume"
                            : "connection.connect",
                  )}
                </Button>
                <Button size="sm" variant="outline" onClick={onDiagnose}>
                  <Stethoscope className="size-4" />
                  {t("bundleActions.diagnose")}
                </Button>
              </>
            )}
            {onEdit && (!expired || canEdit) && <Button size="sm" variant="outline" onClick={onEdit}>
              <Pencil className="size-4" />
              {t("common.edit")}
            </Button>}
            <MoreActions
              {...{ share, disabled, onEditShare, onDuplicate, onDelete, onSwitch, menuOpen, onMenuChange }}
              serviceId={bundle.id}
              connected={!!onConnect && !limits.stopped}
            />
          </div>
        </div>
      </div>
    </article>
  );
}

function AgentLogos({
  coverage,
  onOpen,
}: {
  coverage: ReturnType<typeof bundleClientCoverage>;
  onOpen: () => void;
}) {
  const { t } = useTranslation();
  const clients = [...clientSummary(coverage)].filter(([, status]) => status === "supported");
  if (!clients.length) return null;
  return (
    <div className="flex flex-wrap items-center gap-1" aria-label={t("providerBundle.cardClients")}>
      {clients.map(([family]) => {
        const protocols = new Set(
          coverage.flatMap((item) =>
            item.reviews
              .filter((row) => row.client === family && row.verificationLevel !== "fixture_verified")
              .map((row) => PROTOCOL_NAMES[row.protocol]),
          ),
        );
        const label = [
          agentClientDisplayName(family),
          t("providerBundle.clientStatus.supported"),
          ...protocols,
        ].join(" · ");
        return (
          <button
            key={family}
            type="button"
            onClick={onOpen}
            title={label}
            aria-label={label}
            className="inline-flex size-7 items-center justify-center rounded hover:bg-muted focus-visible:ring-inset"
          >
            <AgentMark family={family} />
          </button>
        );
      })}
    </div>
  );
}

function MoreActions({
  serviceId,
  share,
  disabled,
  connected,
  onEditShare,
  onDuplicate,
  menuOpen,
  onMenuChange,
  onDelete,
  onSwitch,
}: Pick<
  ProviderBundleCardProps,
  "share" | "onEditShare" | "onDuplicate" | "onDelete" | "onSwitch" | "menuOpen" | "onMenuChange"
> & { serviceId: string; disabled: boolean; connected: boolean }) {
  const { t } = useTranslation();
  const [localOpen, setLocalOpen] = useState(false);
  const setOpen = onMenuChange ?? setLocalOpen;
  async function copyLink() {
    if (!share) return;
    try {
      const info = await getShareConnectInfo(share.id);
      if (info.shareId !== share.id || info.subdomain !== share.subdomain) throw new Error();
      await copyText(shareLink(info));
      toast.success(t("connection.copied"));
    } catch {
      toast.error(t("connection.copyFailed"));
    }
  }
  function item(label: string, action: () => void, danger = false, blocked = false) {
    return (
      <Button
        type="button"
        size="sm"
        variant="ghost"
        disabled={blocked}
        className={cn("w-full justify-start", danger && "text-destructive hover:text-destructive")}
        onClick={() => {
          if (!onMenuChange || action === copyLink) setOpen(false);
          action();
        }}
      >
        {label}
      </Button>
    );
  }
  return (
    <Popover open={menuOpen ?? localOpen} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          size="icon"
          variant="ghost"
          className="absolute right-0 top-0 size-8 md:static"
          data-service-menu={serviceId}
          aria-label={t("bundleActions.more")}
        >
          <Ellipsis className="size-4" />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-auto min-w-44 p-1">
        {share && onEditShare && item(t("providerBundle.editShare"), onEditShare, false, disabled)}
        {connected && item(t("connection.link"), copyLink, false, disabled)}
        {onSwitch && item(t("switchService.title"), onSwitch, false, disabled)}
        {item(t("bundleActions.clone"), onDuplicate)}
        <hr className="my-1" />
        {item(t("confirm.deleteProvider"), onDelete, true, disabled)}
      </PopoverContent>
    </Popover>
  );
}
