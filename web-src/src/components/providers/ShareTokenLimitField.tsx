import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { formatTokenAmount, parseShareTokenLimit, SHARE_TOKEN_PRESETS } from "@/utils/shareFormUtils";

export type TokenReference = { total: number; average: number } | "typical";

export function ShareTokenLimitField({
  id, value, onChange, disabled, reference, used, saved, user,
}: {
  id: string;
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  reference?: TokenReference;
  used?: number;
  saved?: string;
  /** User drafts remember the last amount when the unlimited checkbox is ticked. */
  user?: { unlimited: boolean; onUnlimitedChange: (checked: boolean) => void; error?: string };
}) {
  const { t, i18n } = useTranslation();
  const format = (n: number) => formatTokenAmount(n, i18n.language);
  const input = user?.unlimited ? "" : value;
  const limit = parseShareTokenLimit(input, saved);
  const error = limit === "invalid" ? t("provider.share.limitInvalid") : user?.error;

  function limitNote(amount: number) {
    if (used != null && amount <= used) {
      return (
        <p id={`${id}-stop`} className="text-warning">
          {t(user ? "share.userLimit.quotaStop" : "provider.share.quotaStop", { used: format(used) })}
        </p>
      );
    }
    const value = format(amount);
    if (!reference || reference === "typical") return <p>{t("share.userLimit.tokenEcho", { value })}</p>;
    const requests = Math.floor((amount - (used ?? 0)) / reference.average);
    const estimate = used ? "share.userLimit.remainingEstimate" : "share.userLimit.requestEstimate";
    return (
      <p className={cn(requests < 20 && "text-warning")}>
        {requests === 0 ? t("share.userLimit.belowOneRequest", { value })
          : t(estimate, { value, requests: requests.toLocaleString(i18n.language) })}
      </p>
    );
  }

  return (
    <>
      <Input id={id} type="text" value={input} disabled={disabled} placeholder={t("share.unlimited")}
        aria-invalid={error ? true : undefined} aria-describedby={`${id}-note`}
        className={cn("min-w-0", error && "border-destructive")}
        onChange={event => onChange(event.target.value)} />
      <div id={`${id}-presets`} role="group" aria-label={t("share.tokenLimit")} className="flex flex-wrap gap-1.5">
        {user ? (
          <div className="flex h-7 items-center gap-1.5">
            <Checkbox id={`${id}-unlimited`} disabled={disabled} checked={user.unlimited && !disabled}
              aria-label={`${t("share.tokenLimit")}: ${t("share.unlimited")}`}
              onCheckedChange={checked => user.onUnlimitedChange(checked === true)} />
            <label htmlFor={`${id}-unlimited`} className="text-xs font-medium">{t("share.unlimited")}</label>
          </div>
        ) : (
          <Button type="button" variant={limit === "unlimited" ? "secondary" : "outline"}
            size="sm" className="h-7 px-2 text-xs" disabled={disabled} aria-pressed={limit === "unlimited"}
            onClick={() => onChange("")}>{t("share.unlimited")}</Button>
        )}
        {SHARE_TOKEN_PRESETS.map(preset => (
          <Button type="button" key={preset} variant={limit === preset ? "secondary" : "outline"}
            size="sm" className="h-7 px-2 text-xs" disabled={disabled} aria-pressed={limit === preset}
            onClick={() => onChange(String(preset))}>
            {format(preset)}
          </Button>
        ))}
      </div>
      <div id={`${id}-note`} className="space-y-1 text-xs text-muted-foreground [overflow-wrap:anywhere]">
        <div aria-live="polite" className="space-y-1">
          {error && <p className="text-destructive">{error}</p>}
          {limit === "legacy" && <p className="text-warning">{t("provider.share.limitLegacyZero")}</p>}
          {typeof limit === "number" && limitNote(limit)}
        </div>
        {typeof limit !== "number" && <p>{t("provider.share.tokenLimitHint")}</p>}
        {reference && <p id={`${id}-reference`}>
          {reference === "typical" ? t("share.userLimit.typicalUsage")
            : t("share.userLimit.recentUsage", { total: format(reference.total), average: format(reference.average) })}
        </p>}
        {user && <p>{t("share.userLimit.limitHint")}</p>}
      </div>
    </>
  );
}
