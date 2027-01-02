import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Copy, X } from "lucide-react";
import { toast } from "sonner";
import { AgentClientName } from "@/components/AgentClientName";
import { serviceAdvice } from "@/components/providers/healthExplanation";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { agentClientLabel, UNRECORDED_CLIENT } from "@/lib/agentClients";
import { copyText } from "@/lib/clipboard";
import { useUsageRequest } from "@/lib/query/usage";
import { requestProcessedTokens, type UsageRequest } from "@/types/usage";
import { requestTokenAmount, formatDurationMs, getLocaleFromLanguage, isFailedRequest, isServerToolFailure, requestDurationMs, requestServiceReason, usageModel, usageService } from "./format";
import { RequestOutcome } from "./RequestLogRow";
import { RequestMeteringEvidencePanel } from "./RequestMeteringEvidencePanel";
import { useFailureServices } from "./useFailureServices";

interface Selection {
  requestId: string;
  trigger: HTMLElement;
}

export function useRequestDetail() {
  const [selection, setSelection] = useState<Selection>();
  return {
    select: (requestId: string, trigger: HTMLTableRowElement) => setSelection({ requestId, trigger }),
    detail: selection && <RequestDetailPanel {...selection} onClose={() => setSelection(undefined)} />,
  };
}

function Detail({ label, value }: { label: string; value: ReactNode }) {
  if (value == null || (typeof value === "string" && (!value.trim() || value.trim() === "-"))) return null;
  return (
    <div className="min-w-0 space-y-0.5">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd>{value}</dd>
    </div>
  );
}

export function FailureAction({ request, onClose }: { request: UsageRequest; onClose?: () => void }) {
  const { t } = useTranslation();
  const { edit, serviceFor, canEditTools } = useFailureServices();
  const block = request.shareBlock;
  const toolBlock = block?.reason === "capability_disabled";
  const operation = block?.operations?.[0];
  const target = toolBlock && operation && request.userEmail ? { email: request.userEmail, operation } : undefined;
  const modelBlock = block?.reason === "model_not_allowed";
  const bundle = (block || request.failureClass === "blocked") && request.shareId
    ? serviceFor({ shareId: request.shareId ?? undefined, app: request.app })
    : serviceFor({ bundleId: request.bundleId });
  const reason = requestServiceReason(request);
  const restarted = request.failureKind === "server_restarted";
  const stopped = request.failureClass === "stopped";
  let advice;
  if (restarted || stopped) {
    advice = t(restarted ? "usage.requestAdvice.serverRestarted" : "usage.requestAdvice.stopped");
  } else if (block) {
    const action = t(`usage.blockAction.${block.reason}`, "");
    advice = action ? t("usage.requestAdvice.blockAction", { action }) : t("usage.requestAdvice.blocked");
  } else if (request.failureKind === "context_length_exceeded") {
    advice = t("usage.requestAdvice.contextLengthExceeded");
  } else if (isServerToolFailure(request)) {
    advice = t("usage.requestAdvice.serverToolUnsupported");
  } else if (reason === "timeout") {
    advice = t("usage.requestAdvice.timeout");
  } else if (reason) {
    advice = serviceAdvice(reason, bundle?.surfaces[request.app] ?? request, t);
  } else {
    advice = t(`usage.requestAdvice.${request.failureClass ?? "unknown"}`, t("usage.requestAdvice.unknown"));
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <p className="min-w-0 flex-[1_1_16rem]"><span className="sr-only">{t("usage.blockAdvice")} </span>{advice}</p>
      {bundle && !restarted && !stopped && (!toolBlock || canEditTools(request.shareId, request.userEmail)) && (
        <Button size="sm" onClick={() => { onClose?.(); edit(bundle, modelBlock ? "model" : target); }}>{t("usage.openService")}</Button>
      )}
    </div>
  );
}

function Essentials({ request, locale }: { request: UsageRequest; locale: string }) {
  const { t } = useTranslation();
  const requested = request.requestedModel || request.model;
  const actual = request.actualModel || request.model;
  const model = request.shareBlock?.reason === "model_not_allowed"
    ? request.requestedModel || t("usage.modelUnrecorded")
    : requested && actual && actual !== requested
    ? `${usageModel(t, requested)} → ${usageModel(t, actual)}`
    : (requested || actual) && usageModel(t, requested || actual);
  const client = request.clientFamily && request.clientFamily !== UNRECORDED_CLIENT
    ? <AgentClientName family={request.clientFamily} label={agentClientLabel(request.clientFamily, request.clientVersion, {
      unrecorded: t("usage.clientUnrecorded"), other: t("usage.clientOther"),
    })} />
    : request.requestAgent;
  const duration = [
    formatDurationMs(requestDurationMs(request)),
    request.firstTokenMs != null && `${t("usage.firstToken")} ${request.firstTokenMs} ms`,
  ].filter(Boolean).join(" · ");
  const amount = (value: number) => requestTokenAmount(t, value, locale, request.usageEstimated);
  const tokens = [
    [t("usage.freshInput"), request.inputTokens],
    [t("usage.output"), request.outputTokens],
    [t("usage.cacheRead"), request.cacheReadTokens],
    [t("usage.cacheWrite"), request.cacheCreationTokens],
  ] as const;
  const imageDimensions = request.imageWidth != null && request.imageHeight != null
    ? `${request.imageWidth} × ${request.imageHeight}` : request.imageSize;

  return (
    <dl className="grid grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3">
      <Detail label={t("usage.startedAt")} value={new Date(request.startedAtMs).toLocaleString(locale)} />
      <Detail label={t("usage.user")} value={request.userEmail} />
      <Detail label={t("usage.share")} value={request.shareName} />
      <Detail label={t("usage.providerBundle")} value={usageService(t, request).name} />
      <Detail label={t("usage.surface")} value={t(`usage.appFilter.${request.app}`, request.app)} />
      <Detail label={t("usage.requestedModel")} value={model} />
      <Detail label={t("usage.requestAgent")} value={client} />
      <Detail label={t("usage.endToEnd")} value={duration} />
      {request.attemptCount > 1 && <Detail label={t("usage.attempts")} value={request.attemptCount} />}
      <Detail label={t("usage.imageCount")} value={request.imageCount} />
      <Detail label={t("usage.imageDimensions")} value={imageDimensions} />
      {tokens.some(([, value]) => value != null) && (
        <div className="col-span-full space-y-1">
          <dt className="text-xs text-muted-foreground">{t("usage.processedTokens")}</dt>
          <dd className="flex flex-wrap gap-x-4 gap-y-1 tabular-nums">
            {tokens.map(([label, value]) => value != null && <span key={label}>{label} {amount(value)}</span>)}
            <strong>{t("usage.tokenTotal")} {amount(requestProcessedTokens(request))}</strong>
          </dd>
          {request.usageEstimated && <dd className="text-xs text-muted-foreground">{t("usage.usageEstimated")}</dd>}
        </div>
      )}
    </dl>
  );
}

function TechnicalDetails({ request, locale }: { request: UsageRequest; locale: string }) {
  const { t } = useTranslation();
  const service = usageService(t, request);
  const yesNo = (value?: boolean) => value == null ? null : t(value ? "usage.yes" : "usage.no");
  const tier = request.serviceTierDecision;
  async function copyId() {
    try {
      await copyText(request.requestId);
      toast.success(t("common.copied"));
    } catch {
      toast.error(t("connection.copyFailed"));
    }
  }

  return (
    <details className="border-t pt-3">
      <summary className="cursor-pointer font-medium">{t("share.technicalInfo")}</summary>
      <dl className="mt-3 grid gap-3 sm:grid-cols-2 lg:grid-cols-3 [&_dd]:font-mono [&_dd]:text-xs">
        <div className="col-span-full">
          <dt className="text-xs text-muted-foreground">{t("usage.requestId")}</dt>
          <dd className="flex items-center gap-2">
            {request.requestId}
            <Button type="button" variant="ghost" size="icon" className="shrink-0" onClick={copyId}
              aria-label={`${t("common.copy")} · ${t("usage.requestId")}`} title={t("common.copy")}>
              <Copy className="size-4" />
            </Button>
          </dd>
        </div>
        <Detail label={t("usage.recordKind")} value={request.recordKind} />
        <Detail label={t("usage.parentRequestId")} value={request.parentRequestId} />
        <Detail label={t("usage.completedAt")} value={request.completedAtMs > 0 ? new Date(request.completedAtMs).toLocaleString(locale) : null} />
        <Detail label={t("usage.rawOutcome")} value={request.outcome} />
        <Detail label={t("usage.failureKind")} value={request.failureKind} />
        <Detail label={t("usage.errorMessage")} value={request.errorMessage} />
        <Detail label={t("usage.usageStateLabel")} value={request.usageState && t(`usage.usageState.${request.usageState}`, request.usageState)} />
        <Detail label={t("usage.usageRevision")} value={request.usageRevision} />
        <Detail label={t("usage.surface")} value={request.app} />
        <Detail label={t("usage.bundleId")} value={service.id} />
        <Detail label={t("usage.familyId")} value={request.familyId} />
        <Detail label={t("usage.supportedApps")} value={request.supportedApps.map(app => t(`usage.appFilter.${app}`, app)).join(", ")} />
        <Detail label={t("usage.providerId")} value={service.id && request.providerId} />
        <Detail label={t("usage.providerType")} value={service.id && request.providerType} />
        <Detail label={t("usage.profileId")} value={request.profileId} />
        <Detail label={t("usage.account")} value={request.accountDisplay} />
        <Detail label={t("usage.accountRef")} value={request.accountRef} />
        <Detail label={t("usage.identityGeneration")} value={request.authIdentityGeneration} />
        <Detail label={t("usage.shareId")} value={request.shareId} />
        <Detail label={t("usage.shareSlug")} value={request.shareSlug} />
        <Detail label={t("usage.userCountry")} value={[request.userCountry, request.userCountryIso3].filter(Boolean).join(" · ")} />
        <Detail label={t("usage.dataSourceLabel")} value={request.dataSource} />
        <Detail label={t("usage.sessionId")} value={request.sessionId} />
        <Detail label={t("usage.actualModelSource")} value={request.actualModelSource} />
        <Detail label={t("usage.requestedReasoningEffort")} value={request.requestedReasoningEffort} />
        <Detail label={t("usage.effectiveReasoningEffort")} value={request.effectiveReasoningEffort} />
        <Detail label={t("usage.clientServiceTier")} value={request.clientServiceTier} />
        <Detail label={t("usage.effectiveServiceTier")} value={request.effectiveServiceTier} />
        <Detail label={t("usage.fastDecision")} value={tier && t(`usage.serviceTierDecision.${tier}`, tier)} />
        {request.attemptCount <= 1 && <Detail label={t("usage.attempts")} value={request.attemptCount} />}
        <Detail label={t("usage.upstreamDuration")} value={request.upstreamDurationMs != null ? `${request.upstreamDurationMs} ms` : null} />
        <Detail label={t("usage.streaming")} value={yesNo(request.isStreaming)} />
        <Detail label={t("usage.streamStatus")} value={request.streamStatus} />
        <Detail label={t("usage.rawInput")} value={request.rawInputTokens?.toLocaleString(locale)} />
        <Detail label={t("usage.reportedTotal")} value={request.totalTokens?.toLocaleString(locale)} />
        <Detail label={t("usage.imageBytes")} value={request.imageBytes?.toLocaleString(locale)} />
        <Detail label={t("usage.imageFormat")} value={request.imageFormat} />
      </dl>
    </details>
  );
}

export function RequestDetailPanel({ requestId, trigger, onClose }: Selection & { onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const response = useUsageRequest(requestId);
  const request = response.data?.data;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language);

  return (
    <Dialog open onOpenChange={open => { if (!open) onClose(); }}>
      <DialogContent zIndex="nested" aria-describedby={undefined}
        className="max-h-[90dvh] w-[calc(100%-1rem)] max-w-3xl overflow-hidden rounded-xl"
        onCloseAutoFocus={event => {
          event.preventDefault();
          trigger.focus({ preventScroll: true });
        }}
      >
        <DialogHeader className="flex-row items-center justify-between gap-3 space-y-0 px-4 py-3 sm:px-6">
          <DialogTitle>{t("usage.requestDetail")}</DialogTitle>
          <DialogClose asChild>
            <Button variant="ghost" size="icon" aria-label={t("common.close")}><X className="size-4" /></Button>
          </DialogClose>
        </DialogHeader>
        <div className="min-h-0 space-y-4 overflow-y-auto p-4 text-sm [overflow-wrap:anywhere] sm:p-6">
          {response.isLoading ? <div className="h-64 animate-pulse rounded bg-muted" /> : response.isError || !request ? (
            <div className="py-16 text-center text-muted-foreground">{t(response.isError ? "usage.queryFailed" : "usage.requestNotFound")}</div>
          ) : (
            <>
              <section className="space-y-2 rounded-lg bg-muted/50 p-3">
                <h3 className="text-base font-semibold"><RequestOutcome row={request} /></h3>
                {isFailedRequest(request) && <FailureAction request={request} onClose={onClose} />}
              </section>
              <Essentials request={request} locale={locale} />
              {request.shareId && <RequestMeteringEvidencePanel key={request.requestId} shareId={request.shareId} requestId={request.requestId} />}
              <TechnicalDetails request={request} locale={locale} />
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
