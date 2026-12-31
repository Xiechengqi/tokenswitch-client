import { Timer } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { ProviderRequestDefaults } from "@/lib/api/providers";
import { matchesBundleValidationIssue } from "./bundleValidation";
import { ConfigCard } from "./ConfigCard";
import type { useProviderDraft } from "./useProviderDraft";
import type { useProviderValidation } from "./useProviderValidation";

export function ProviderTimeoutsCard({
  state,
  validationState,
  requestDefaults,
}: {
  state: ReturnType<typeof useProviderDraft>;
  validationState: ReturnType<typeof useProviderValidation>;
  requestDefaults: ProviderRequestDefaults | null;
}) {
  const { t } = useTranslation();
  const { draft, setDraft } = state;
  const { validation, validationMessage } = validationState;
  const panel = useProviderPanel("transport");
  const custom = Object.values(draft.transport).some((value) => value.trim());
  const defaults =
    draft.familyId === "family.opencode_zen" && requestDefaults?.streamFirstByteTimeoutSeconds === 300
      ? { ...requestDefaults, streamFirstByteTimeoutSeconds: 120 }
      : requestDefaults;
  return (
    <ConfigCard
      id="bundle-card-transport"
      title={t("providerBundle.connectionTimeouts")}
      icon={<Timer className="h-4 w-4 text-muted-foreground" />}
      summary={t(custom ? "providerEdit.customTimeout" : "providerEdit.defaultTimeout")}
      open={panel.open}
      onOpenChange={panel.setOpen}
    >
      <div className="space-y-3">
        <p className="text-xs text-muted-foreground">{t("providerBundle.timeoutHint")}</p>
        <div className="grid gap-3 sm:grid-cols-3">
          {[
            {
              key: "timeoutSeconds" as const,
              defaultKey: "requestTimeoutSeconds" as const,
              label: t("providerBundle.requestTimeoutShort", {
                defaultValue: "请求超时",
              }),
              max: 3_600,
            },
            {
              key: "streamFirstByteTimeoutSeconds" as const,
              defaultKey: "streamFirstByteTimeoutSeconds" as const,
              label: t("providerBundle.firstByteTimeoutShort", {
                defaultValue: "首字节超时",
              }),
              max: 600,
            },
            {
              key: "streamIdleTimeoutSeconds" as const,
              defaultKey: "streamIdleTimeoutSeconds" as const,
              label: t("providerBundle.streamIdleTimeoutShort", {
                defaultValue: "流空闲超时",
              }),
              max: 3_600,
            },
          ].map(({ key, defaultKey, label, max }) => (
            <div key={key} className="space-y-1.5">
              <Label htmlFor={`provider-bundle-${key}`} className="text-xs font-normal text-muted-foreground">
                {label}
              </Label>
              {/* The unit belongs in the field, not in the label: three labels
                            each ending in "（秒）" made the row read as boilerplate. */}
              <div className="relative">
                <Input
                  id={`provider-bundle-${key}`}
                  aria-invalid={matchesBundleValidationIssue(validation, key)}
                  aria-describedby={validation?.field === key ? "bundle-issue" : undefined}
                  type="number"
                  min={1}
                  max={max}
                  step={1}
                  value={draft.transport[key]}
                  placeholder={defaults ? String(defaults[defaultKey]) : undefined}
                  className="pr-9 focus:placeholder:text-transparent [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
                  onChange={(event) =>
                    setDraft((current) => ({
                      ...current,
                      transport: {
                        ...current.transport,
                        [key]: event.target.value,
                      },
                    }))
                  }
                />
                <span className="pointer-events-none absolute inset-y-0 right-3 flex items-center text-xs text-muted-foreground">
                  {t("providerBundle.secondsUnit", {
                    defaultValue: "秒",
                  })}
                </span>
              </div>
              {matchesBundleValidationIssue(validation, key) && validation && (
                <p className="text-xs text-destructive">{validationMessage(validation)}</p>
              )}
            </div>
          ))}
        </div>
      </div>
    </ConfigCard>
  );
}
