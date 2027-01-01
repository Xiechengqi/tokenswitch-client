import { extractErrorMessage } from "@/utils/errorUtils";
import { checkReason } from "@/components/providers/healthExplanation";
import { useQueryClient } from "@tanstack/react-query";
import { providerHealthKeys } from "@/lib/query/providerHealth";
import { useState, useCallback, useRef } from "react";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { modelTestProvider, type StreamCheckResult, type ZenDiagnostic } from "@/lib/api/model-test";
import type { AppId } from "@/lib/api";

/**
 * 供应商真实模型测试。
 *
 * 该检查会发送真实模型请求，用于验证鉴权、模型、配额和协议转换是否可用。
 * 与轻量“测试链接”不同，它可以作为供应商健康状态恢复信号。
 */
export function useModelTest(appId: AppId, display: "toast" | "inline" | "silent" = "toast") {
  const { t } = useTranslation();
  const client = useQueryClient();
  const active = useRef(new Set<string>());
  const [testingIds, setTestingIds] = useState<Set<string>>(new Set());

  const testProvider = useCallback(
    async (
      providerId: string,
      providerName: string,
      zenDiagnostic?: ZenDiagnostic,
      signal?: AbortSignal,
    ): Promise<StreamCheckResult | null> => {
      if (active.current.has(providerId)) return null;
      active.current.add(providerId);
      setTestingIds(new Set(active.current));

      try {
        const result = signal
          ? await modelTestProvider(appId, providerId, zenDiagnostic, signal)
          : zenDiagnostic
            ? await modelTestProvider(appId, providerId, zenDiagnostic)
            : await modelTestProvider(appId, providerId);
        if (signal?.aborted) return null;
        if (display === "silent" || (!result.success && display === "inline")) return result;
        const zenWait =
          result.errorCategory === "zenRequestGate" ||
          result.errorCategory === "zenLocalCooldown";
        const retryHint =
          typeof result.retryAfterSeconds === "number" &&
          Number.isFinite(result.retryAfterSeconds) &&
          result.retryAfterSeconds > 0
            ? t(zenWait ? "streamCheck.zenWaitUntil" : "streamCheck.retryAt", {
                time: new Date(
                  Date.now() + Math.min(result.retryAfterSeconds, 86400) * 1000,
                ).toLocaleString(),
              })
            : "";
        const testedModel = result.modelUsed
          ? t("streamCheck.testedModel", { model: result.modelUsed })
          : undefined;

        if (result.status === "operational") {
          toast.success(
            t("streamCheck.operational", {
              providerName,
              responseTimeMs: result.responseTimeMs,
              defaultValue: `${providerName} 模型测试正常 (${result.responseTimeMs}ms)`,
            }),
            { closeButton: true, description: testedModel },
          );
        } else if (result.status === "degraded") {
          toast.warning(
            t("streamCheck.degraded", {
              providerName,
              responseTimeMs: result.responseTimeMs,
              defaultValue: `${providerName} 模型可用但较慢 (${result.responseTimeMs}ms)`,
            }),
            { description: testedModel },
          );
        } else if (result.errorCategory?.startsWith("upstream_response_")) {
          toast.error(t(`usage.serviceFailure.${checkReason(result.errorCategory)}`), { description: providerName, closeButton: true });
        } else if (result.errorCategory === "modelNotFound") {
          toast.error(
            t("streamCheck.modelNotFound", {
              providerName,
              model: result.modelUsed,
              defaultValue: `${providerName} 测试模型 ${result.modelUsed} 不存在或已下架`,
            }),
            {
              description: t("streamCheck.modelNotFoundHint", {
                defaultValue: "该模型可能已被供应商弃用。请更新 Client 默认值或服务的测试模型。",
              }),
              duration: 10000,
              closeButton: true,
            },
          );
        } else if (
          zenWait ||
          result.errorCategory === "zenLocalCapacity" ||
          result.errorCategory === "zenProbeBudget" ||
          result.errorCategory === "zenRegionRejected" ||
          result.errorCategory === "zenFrontProxyRefused"
        ) {
          toast.warning(t(`streamCheck.${result.errorCategory}`, { providerName }), {
            description: [
              zenWait && t(`streamCheck.${result.errorCategory}Hint`),
              retryHint,
              result.message,
            ].filter(Boolean).join("\n"),
            duration: 10000,
            closeButton: true,
          });
        } else if (
          result.errorCategory === "zenFreeUsageLimit" ||
          result.errorCategory === "zenFreeTierGate"
        ) {
          toast.warning(t("streamCheck.zenFreeAccess", { providerName }), {
            description: [t("streamCheck.zenFreeAccessHint"), retryHint, result.message]
              .filter(Boolean)
              .join("\n"),
            duration: 10000,
            closeButton: true,
          });
        } else if (result.errorCategory === "quotaExceeded" || result.errorCategory === "rateLimit") {
          const rateLimited = result.errorCategory === "rateLimit";
          const hint = t(
            rateLimited ? "streamCheck.rateLimitHint" : "streamCheck.quotaExceededHint",
            { defaultValue: "" },
          );
          toast.warning(
            t(rateLimited ? "streamCheck.rateLimit" : "streamCheck.quotaExceeded", {
              providerName,
              defaultValue: rateLimited
                ? `${providerName} requests are limited; try again later`
                : `${providerName} upstream quota is insufficient`,
            }),
            {
              description: [hint, retryHint, result.message].filter(Boolean).join("\n"),
              duration: 10000,
              closeButton: true,
            },
          );
        } else if (result.errorCategory === "codexOauthTokenInvalidated") {
          toast.warning(
            t("streamCheck.codexOauthTokenInvalidated", {
              providerName,
              defaultValue: "{{providerName}} 的 OAuth 令牌已被上游撤销",
            }),
            {
              description: t("streamCheck.codexOauthTokenInvalidatedHint", {
                defaultValue:
                  "tokenswitch retried after refreshing the token, but OpenAI still rejected it. Sign in with OpenAI OAuth again.",
              }),
              duration: 10000,
              closeButton: true,
            },
          );
        } else if (result.errorCategory === "tokenInvalidated") {
          toast.warning(
            t("streamCheck.tokenInvalidated", {
              providerName,
              defaultValue: "{{providerName}} 的认证令牌已被上游撤销",
            }),
            {
              description: t("streamCheck.tokenInvalidatedHint", {
                defaultValue: "Refresh the managed account sign-in and try again.",
              }),
              duration: 10000,
              closeButton: true,
            },
          );
        } else {
          toast.error(
            t("streamCheck.failed", {
              providerName,
              message: result.message,
              defaultValue: `${providerName} 模型测试失败: ${result.message}`,
            }),
            {
              duration: 8000,
              closeButton: true,
            },
          );
        }

        return result;
      } catch (e) {
        if (signal?.aborted || display !== "toast") return null;
        toast.error(
          t("streamCheck.error", {
            providerName,
            error: extractErrorMessage(e),
            defaultValue: `${providerName} 检查出错: ${extractErrorMessage(e)}`,
          }),
        );
        return null;
      } finally {
        // Cancellation may race with the server committing the observation.
        void client.invalidateQueries({ queryKey: providerHealthKeys.app(appId) });
        active.current.delete(providerId);
        setTestingIds(new Set(active.current));
      }
    },
    [appId, display, client, t],
  );

  const isTesting = useCallback((providerId: string) => testingIds.has(providerId), [testingIds]);

  return { testProvider, isTesting };
}
