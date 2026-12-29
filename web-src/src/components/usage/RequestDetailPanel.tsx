import { RequestMeteringEvidencePanel } from "./RequestMeteringEvidencePanel";
import { useTranslation } from "react-i18next";

import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { AgentClientName } from "@/components/AgentClientName";
import { agentClientLabel } from "@/lib/agentClients";
import { useUsageRequest } from "@/lib/query/usage";
import { requestProcessedTokens, usageToken } from "@/types/usage";
import { usageService, usageModel, getLocaleFromLanguage, outcomeLabelKey } from "./format";

interface RequestDetailPanelProps {
  requestId: string;
  onClose: () => void;
}

function Detail({ label, value, mono = false }: { label: string; value: React.ReactNode; mono?: boolean }) {
  return <div className="min-w-0"><dt className="text-xs text-muted-foreground">{label}</dt><dd className={`mt-1 break-words text-sm ${mono ? "font-mono text-xs" : ""}`}>{value ?? "-"}</dd></div>;
}

export function RequestDetailPanel({ requestId, onClose }: RequestDetailPanelProps) {
  const { t, i18n } = useTranslation();
  const response = useUsageRequest(requestId);
  const request = response.data?.data;
  const locale = getLocaleFromLanguage(i18n.resolvedLanguage || i18n.language || "en");
  const service = request && usageService(t, request);
  const block = request?.shareBlock;
  const yes = t("usage.yes", "Yes");
  const no = t("usage.no", "No");
  const serviceTierDecision = request?.serviceTierDecision
    ? t(`usage.serviceTierDecision.${request.serviceTierDecision}`, request.serviceTierDecision)
    : undefined;
  const imageDimensions = request?.imageWidth != null && request.imageHeight != null
    ? `${request.imageWidth} x ${request.imageHeight}`
    : request?.imageSize;

  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent className="max-h-[85vh] max-w-3xl overflow-y-auto">
        <DialogHeader><DialogTitle>{t("usage.requestDetail", "请求详情")}</DialogTitle></DialogHeader>
        {response.isLoading ? <div className="h-64 animate-pulse rounded bg-muted" /> : response.isError ? (
          <div className="py-16 text-center text-muted-foreground">{t("usage.queryFailed", "读取失败")}</div>
        ) : !request ? (
          <div className="py-16 text-center text-muted-foreground">{t("usage.requestNotFound", "请求未找到")}</div>
        ) : (
          <div className="space-y-6">
            {request.shareId && <RequestMeteringEvidencePanel key={request.requestId} shareId={request.shareId} requestId={request.requestId} />}
            <dl className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
              <Detail label={t("usage.requestId", "请求 ID")} value={request.requestId} mono />
              <Detail label={t("usage.recordKind", "记录类型")} value={request.recordKind} mono />
              <Detail label={t("usage.parentRequestId", "父请求 ID")} value={request.parentRequestId} mono />
              <Detail label={t("usage.startedAt", "开始时间")} value={new Date(request.startedAtMs).toLocaleString(locale)} />
              <Detail label={t("usage.completedAt", "完成时间")} value={request.completedAtMs > 0 ? new Date(request.completedAtMs).toLocaleString(locale) : t("usage.pending", "进行中")} />
              <Detail label={t("usage.outcome", "结果")} value={`${t(outcomeLabelKey(request), request.outcome)}${block?.limit == null ? "" : " " + block.limit} (${request.statusCode})`} mono />
              {block && <Detail label={t("usage.blockAdvice")} value={t(`usage.blockAction.${block.reason}`)} />}
              <Detail label={t("usage.rawOutcome")} value={request.outcome} mono />
              <Detail label={t("usage.failureKind", "失败代码")} value={request.failureKind} mono />
              <Detail label={t("usage.errorMessage", "错误信息")} value={request.errorMessage} mono />
              <Detail label={t("usage.usageStateLabel", "用量状态")} value={t(`usage.usageState.${request.usageState}`, request.usageState)} mono />
              <Detail label={t("usage.usageRevision", "用量版本")} value={request.usageRevision} />
              <Detail label={t("usage.usageEstimated", "用量是否为估算")} value={request.usageEstimated ? yes : no} />
            </dl>

            <section>
              <h3 className="mb-3 text-sm font-semibold">{t("usage.routeIdentity", "路由与身份")}</h3>
              <dl className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                <Detail label={t("usage.surface", "应用接口")} value={request.app} />
                <Detail label={t("usage.providerBundle", "服务")} value={[service?.name, service?.id].filter(Boolean).join(" · ")} mono />
                <Detail label={t("usage.familyId", "供应商家族")} value={request.familyId} mono />
                <Detail label={t("usage.supportedApps", "支持的应用接口")} value={request.supportedApps.map((app) => t(`usage.appFilter.${app}`, app)).join(", ")} />
                <Detail label={t("usage.providerId", "服务 ID")} value={service?.id && request.providerId} mono />
                <Detail label={t("usage.providerType", "供应商类型")} value={service?.id && request.providerType} mono />
                <Detail label={t("usage.profileId", "Profile ID")} value={request.profileId} mono />
                <Detail label={t("usage.account", "上游账号")} value={request.accountDisplay} mono />
                <Detail label={t("usage.accountRef", "账号引用")} value={request.accountRef} mono />
                <Detail label={t("usage.identityGeneration", "身份代次")} value={request.authIdentityGeneration} />
                <Detail label={t("usage.share", "分享")} value={request.shareName} />
                <Detail label={t("usage.shareId", "Share ID")} value={request.shareId} mono />
                <Detail label={t("usage.shareSlug", "Share 子域名")} value={request.shareSlug} mono />
                <Detail label={t("usage.userEmail", "用户邮箱")} value={request.userEmail} mono />
                <Detail label={t("usage.userCountry", "用户国家/地区")} value={[request.userCountry, request.userCountryIso3].filter(Boolean).join(" · ") || undefined} />
                <Detail label={t("usage.dataSourceLabel", "数据来源")} value={request.dataSource} mono />
                <Detail label={t("usage.requestAgent", "请求客户端")} value={request.clientFamily ? <AgentClientName family={request.clientFamily} label={agentClientLabel(request.clientFamily, request.clientVersion, { unrecorded: t("usage.clientUnrecorded", "未记录"), other: t("usage.clientOther", "其他客户端") })} /> : request.requestAgent} mono />
                <Detail label={t("usage.sessionId", "会话 ID")} value={request.sessionId} mono />
              </dl>
            </section>

            <section>
              <h3 className="mb-3 text-sm font-semibold">{t("usage.modelPath", "模型路径")}</h3>
              <dl className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                <Detail label={t("usage.requestedModel", "请求模型")} value={usageModel(t, request.requestedModel || request.model)} mono />
                <Detail label={t("usage.actualModel", "实际上游模型")} value={usageModel(t, request.actualModel || request.model)} mono />
                <Detail label={t("usage.actualModelSource", "模型决策来源")} value={request.actualModelSource} mono />
                <Detail label={t("usage.requestedReasoningEffort", "请求推理等级")} value={request.requestedReasoningEffort} mono />
                <Detail label={t("usage.effectiveReasoningEffort", "实际推理等级")} value={request.effectiveReasoningEffort} mono />
                <Detail label={t("usage.clientServiceTier", "客户端 Service Tier")} value={request.clientServiceTier} mono />
                <Detail label={t("usage.effectiveServiceTier", "实际 Service Tier")} value={request.effectiveServiceTier} mono />
                <Detail label={t("usage.fastDecision", "Service Tier 决策")} value={serviceTierDecision} />
                <Detail label={t("usage.attempts", "上游尝试次数")} value={request.attemptCount} />
              </dl>
            </section>

            <section>
              <h3 className="mb-3 text-sm font-semibold">{t("usage.performance", "性能与 Token")}</h3>
              <dl className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                <Detail label={t("usage.endToEnd", "耗时")} value={`${request.endToEndDurationMs} ms`} />
                <Detail label={t("usage.upstreamDuration", "上游耗时")} value={`${request.upstreamDurationMs} ms`} />
                <Detail label={t("usage.firstToken", "首字")} value={request.firstTokenMs == null ? "-" : `${request.firstTokenMs} ms`} />
                <Detail label={t("usage.streaming", "流式请求")} value={request.isStreaming ? yes : no} />
                <Detail label={t("usage.streamStatus", "流状态")} value={request.streamStatus} mono />
                <Detail label={t("usage.processedTokens", "Token 用量")} value={requestProcessedTokens(request).toLocaleString(locale)} />
                <Detail label={t("usage.rawInput", "原始输入")} value={request.rawInputTokens?.toLocaleString(locale)} />
                <Detail label={t("usage.freshInput", "输入")} value={usageToken(request.inputTokens).toLocaleString(locale)} />
                <Detail label={t("usage.output", "输出")} value={usageToken(request.outputTokens).toLocaleString(locale)} />
                <Detail label={t("usage.cacheRead", "读取缓存")} value={usageToken(request.cacheReadTokens).toLocaleString(locale)} />
                <Detail label={t("usage.cacheWrite", "写入缓存")} value={usageToken(request.cacheCreationTokens).toLocaleString(locale)} />
                <Detail label={t("usage.reportedTotal", "上游上报总量")} value={request.totalTokens?.toLocaleString(locale)} />
              </dl>
            </section>

            {(request.imageCount != null || request.imageBytes != null || request.imageFormat || imageDimensions) && (
              <section>
                <h3 className="mb-3 text-sm font-semibold">{t("usage.imageOutput", "图片输出")}</h3>
                <dl className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
                  <Detail label={t("usage.imageCount", "图片数量")} value={request.imageCount} />
                  <Detail label={t("usage.imageBytes", "输出字节")} value={request.imageBytes?.toLocaleString(locale)} />
                  <Detail label={t("usage.imageFormat", "图片格式")} value={request.imageFormat} mono />
                  <Detail label={t("usage.imageDimensions", "图片尺寸")} value={imageDimensions} mono />
                </dl>
              </section>
            )}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
