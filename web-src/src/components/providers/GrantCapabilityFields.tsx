import { useEffect, useState, useId, useRef } from "react";
import { useTranslation } from "react-i18next";
import { shareApi } from "@/lib/api/share";
import type { ShareOperation } from "@/lib/share-capabilities";
import { grantMediaOperationLabel, type GrantPreview } from "@/lib/grant-capability-preview";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { Label } from "@/components/ui/label";
import { useCurrentLogin } from "./shareValueHooks";

interface Props {
  shareId?: string;
  focusOperation?: ShareOperation;
  revision?: number;
  activePricingRevision?: string | null;
  email: string;
  operations: ShareOperation[];
  reconfirm: ShareOperation[];
  quota: "usd" | "tokens" | "unlimited";
  disabled?: boolean;
  onChange: (operations: ShareOperation[]) => void;
  onReconfirm: (operation: ShareOperation) => void;
}

export function GrantCapabilityFields({ focusOperation, shareId, revision, activePricingRevision, email, operations, reconfirm, quota, disabled, onChange, onReconfirm }: Props) {
  const { t } = useTranslation();
  const login = useCurrentLogin();
  const id = useId();
  // The quota readiness poll sees a newly active tariff without a Share edit.
  const pricingKey = quota === "usd" ? activePricingRevision ?? "" : null;
  const key = shareId && revision != null && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)
    ? JSON.stringify([login, shareId, revision, email, pricingKey])
    : null;
  const [response, setResponse] = useState<{ key: string; preview?: GrantPreview }>();
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!key || !shareId || revision == null) return;
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      try {
        const preview = await shareApi.previewGrantCapabilities(shareId, {
          expectedConfigRevision: revision, subject: email, grantCapabilityEdits: {},
        }, controller.signal);
        if (!controller.signal.aborted) setResponse({ key, preview });
      } catch {
        if (!controller.signal.aborted) setResponse({ key });
      }
    }, 180);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [email, key, retry, revision, shareId]);
  const focused = useRef(false);
  useEffect(() => {
    if (!focusOperation || focused.current || !response?.preview || response.key !== key) return;
    const control = document.getElementById(id + "-" + focusOperation);
    if (control) {
      focused.current = true;
      control.scrollIntoView?.({ block: "center" });
      control.focus({ preventScroll: true });
    }
  }, [focusOperation, id, key, response]);
  if (!key) return null;
  const result = response?.key === key ? response : undefined;
  const preview = result?.preview;
  const reportedRows = preview?.rows ?? [];
  const rows = [...reportedRows, ...operations.filter(operation => !reportedRows.some(row => row.operation === operation))
    .map(operation => ({ operation, selected: true, available: false, needsReconfirm: false, usdAvailable: undefined, codexBilling: undefined }))];
  if (preview?.ready && !preview.unavailable && !rows.length && !operations.length) return null;
  const unavailable = !!result && (!preview?.ready || preview.unavailable);
  const recheck = () => { setResponse(undefined); setRetry(value => value + 1); };
  const needsPricingCheck = quota === "usd" && reportedRows.some(row => row.codexBilling?.some(
    entry => !entry.storeScope && (entry.status === "price" || entry.status === "verification"),
  ));

  return (
    <fieldset className="min-w-0 space-y-2 border-t border-border pt-3 sm:col-span-2">
      <legend className="pr-2 text-sm font-medium">{t("share.grantMedia.title", "Media generation and tools")}</legend>
      {!result && <p role="status" className="text-xs text-muted-foreground">{t("share.grantMedia.loading", "Loading available operations…")}</p>}
      {unavailable && (
        <p role="status" className="text-xs">
          {t("share.grantMedia.unavailable", "Available operations could not be confirmed.")}{" "}
          <button type="button" className="underline" onClick={recheck}>
            {t("common.retry", "Retry")}
          </button>
        </p>
      )}
      {!unavailable && needsPricingCheck && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          {activePricingRevision && <span>{t("share.grantMedia.billing.recheckHint")}</span>}
          <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={recheck}>
            {t("share.userLimit.valueQuota.readiness.retry")}
          </Button>
        </div>
      )}
      {rows.map(row => {
        const available = (quota === "usd" ? row.usdAvailable : undefined) ?? row.available;
        const checked = operations.includes(row.operation);
        const controlId = id + "-" + row.operation;
        return (
          <div key={row.operation} className="space-y-1">
            <div className="flex min-h-9 items-center justify-between gap-3">
              <Label htmlFor={controlId}>{grantMediaOperationLabel(row.operation)}</Label>
              <Switch id={controlId} checked={checked}
                disabled={disabled || (!checked && (!preview?.ready || unavailable || !available))}
                onCheckedChange={enabled => onChange(enabled ? [...operations, row.operation] : operations.filter(op => op !== row.operation))} />
            </div>
            {quota === "usd" && row.codexBilling?.map(entry => <div key={entry.binding + entry.app} className="break-all text-xs text-muted-foreground">
              <p>{entry.app} · {entry.status === "ready" && entry.boundedDefaults
                ? t("share.grantMedia.billing.bounded")
                : entry.status === "price" && entry.storeScope
                  ? t("share.grantMedia.billing.index")
                  : t(`share.grantMedia.billing.${entry.status}`)}</p>
              {entry.status !== "container" && <details>
                <summary className="cursor-pointer">{t("share.grantMedia.billing.details")}</summary>
                <div className="mt-1 max-h-52 space-y-1 overflow-auto">
                  {entry.routes.length > 0 && <p>{entry.routes.join(", ")}</p>}
                  {entry.imagePrices?.map(check => <p key={check.surface + check.variant}>
                    {check.surface === "images" ? t("codexOauth.imageTransportImages") : check.surface === "images-bridge" ? t("codexOauth.imageTransportResponses") : t("codexOauth.chatImages") + " " + check.surface.toUpperCase()} · {check.model} · {check.variant} · {t(`share.grantMedia.billing.${check.status}`)}
                  </p>)}
                  {entry.storeScope && <p>{t("share.grantMedia.billing.scope")} <code className="select-all">{entry.storeScope}</code></p>}
                  <p>{t("share.grantMedia.billing.binding")} <code className="select-all">{entry.binding}</code></p>
                </div>
              </details>}
            </div>)}
            {checked && row.needsReconfirm && !unavailable && !reconfirm.includes(row.operation) && (
              <button type="button" className="text-xs underline" disabled={disabled} onClick={() => onReconfirm(row.operation)}>
                {t("share.grantMedia.reconfirm", "Entry points changed. Confirm to allow.")}
              </button>
            )}
            {result && checked && !available && <p className="text-xs text-muted-foreground">{t("share.grantMedia.remove", "Unavailable. You can remove permission.")}</p>}
          </div>
        );
      })}
      {operations.length > 0 && quota !== "unlimited" && (
        <p className="text-xs text-muted-foreground">{quota === "tokens"
          ? t("share.grantMedia.tokenHint", "Token limits do not cover media quantities or tool calls.")
          : t("share.grantMedia.usdHint", "Usage debits the USD limit. Requests without a price are rejected.")}</p>
      )}
    </fieldset>
  );
}
