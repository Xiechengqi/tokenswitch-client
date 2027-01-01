import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowRight, CheckCircle2, Circle, Loader2, XCircle } from "lucide-react";
import type { ServerNavigation } from "@/hooks/useServerNavigation";
import type { ConnectionResult } from "@/lib/shareConnection";
import type { UsageRequest } from "@/types/usage";
import { cn } from "@/lib/utils";
import { Button } from "./ui/button";
import { FailureAction, RequestDetailPanel } from "./usage/RequestDetailPanel";
import { RequestOutcome } from "./usage/RequestLogRow";

export type TestResult = ConnectionResult & {
  routerError?: boolean;
  // null means the log was checked but no matching request arrived.
  record?: UsageRequest | null;
};

export function ConnectionRoute({ service, busy, result }: {
  service: string;
  busy: boolean;
  result?: TestResult;
}) {
  const { t } = useTranslation();
  const stop = result?.success ? 3 : !result?.record ? 0 : result.record.failureClass === "blocked" ? 1 : 2;
  return (
    <div role="list" aria-label={t("connection.route")} className="flex flex-wrap items-center gap-1.5">
      {["Router", "Client", service].map((name, index) => {
        const stage = busy ? "testing" : !result || index > stop ? "untested"
          : index === stop ? "stageFailed" : "stagePassed";
        const Icon = { testing: Loader2, untested: Circle, stageFailed: XCircle, stagePassed: CheckCircle2 }[stage];
        return (
          <span key={index} role="listitem" aria-label={name + " · " + t("connection." + stage)}
            className="inline-flex min-w-0 max-w-full items-center gap-1.5">
            {index > 0 && <ArrowRight aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />}
            <span className={cn("inline-flex min-w-0 items-center gap-1.5 rounded-md border px-2 py-1 text-xs font-medium",
              stage === "untested" && "bg-muted/40 text-muted-foreground",
              stage === "stageFailed" && "border-danger/40 bg-danger/10 text-danger",
              stage === "stagePassed" && "border-success/40 bg-success/10 text-success")}>
              <Icon aria-hidden className={cn("size-3.5 shrink-0", busy && "animate-spin")} />
              <span className="[overflow-wrap:anywhere]">{name}</span>
            </span>
          </span>
        );
      })}
    </div>
  );
}

function routerAdvice(status: number | undefined, noRecord: boolean) {
  if (noRecord) {
    if (status === 401) return "keyExpired";
    if (status === 403) return "denied";
  } else {
    if (status === 401 || status === 403) return "loginRequired";
    if (status === 404 || status === 409) return "shareChanged";
  }
  if (status === 429) return "limited";
  if (!status || (noRecord ? [502, 503, 504].includes(status) : status >= 500)) return "disconnected";
  return "retryLater";
}

export function RouterAdvice({ status, noRecord = false, onOpenShareSettings }: {
  status?: number;
  noRecord?: boolean;
  onOpenShareSettings?: () => void;
}) {
  const { t } = useTranslation();
  const advice = routerAdvice(status, noRecord);
  return (
    <div className="space-y-1.5 [overflow-wrap:anywhere]">
      {noRecord && <p className="font-medium">{t("connection.noRecord")}</p>}
      <p>{t("connection." + advice)}</p>
      {advice === "disconnected" && onOpenShareSettings && (
        <Button size="sm" variant="outline" onClick={onOpenShareSettings}>{t("share.openShareSettings")}</Button>
      )}
    </div>
  );
}

export function ConnectionFailure({ request, navigation, onDetailChange }: {
  request: UsageRequest;
  navigation?: ServerNavigation;
  onDetailChange?: (open: boolean) => void;
}) {
  const { t } = useTranslation();
  const trigger = useRef<HTMLButtonElement>(null);
  // Embedded consoles share the Router's history and keep dialogs local.
  const [local, setLocal] = useState(false);
  const history = navigation?.framed ? undefined : navigation;
  const open = history ? history.page.connectionRequest === request.requestId : local;
  useEffect(() => {
    if (!open || !onDetailChange) return;
    onDetailChange(true);
    return () => onDetailChange(false);
  }, [open, onDetailChange]);
  return (
    <>
      <p className="font-medium"><RequestOutcome row={request} showStatus={false} /></p>
      <FailureAction request={request} />
      <Button ref={trigger} size="sm" variant="outline" aria-haspopup="dialog"
        onClick={() => history ? history.open({ ...history.page, connectionRequest: request.requestId }) : setLocal(true)}>
        {t("connection.viewRequest")}
      </Button>
      {open && trigger.current && (
        <RequestDetailPanel requestId={request.requestId} trigger={trigger.current}
          onClose={() => history ? history.close() : setLocal(false)} />
      )}
    </>
  );
}
