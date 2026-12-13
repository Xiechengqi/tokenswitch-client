import { fieldErrorClass } from "./bundleFields";
import { useTranslation } from "react-i18next";
import { ArrowRight, KeyRound } from "lucide-react";
import { useBundleModelCatalogs } from "./useBundleModelCatalogs";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { ManagedAccountSection } from "@/components/providers/forms/ManagedAccountSection";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { ProviderRequestDefaults } from "@/lib/api/providers";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { profileById, type CoreProviderApp, type ProviderFamilySpec } from "@/server/providerRegistry";
import { profileAllowsEndpointEditing } from "@/server/providers/editor/providerDraft";
import { useProviderValidation } from "./useProviderValidation";
import { useProviderDraft } from "./useProviderDraft";
import { BundleCredentialField } from "./BundleCredentialField";
import { cn } from "@/lib/utils";
import { familyCredentialSlots } from "./bundleDraft";
import { bundleValidationFieldId, matchesBundleValidationIssue } from "./bundleValidation";
import { ConfigCard } from "./ConfigCard";
import { StatusDot, useGapLabel } from "./BundleReadinessBar";
import { type BundleGap } from "./bundleReadiness";

function fieldLabel(logical: string): string {
  if (logical.endsWith("/VOLC_ACCESS_KEY_ID")) {
    return "Volcengine Access Key ID";
  }
  if (logical.endsWith("/VOLC_SECRET_ACCESS_KEY")) {
    return "Volcengine Secret Access Key";
  }
  switch (logical) {
    case "access_key_id":
      return "AWS Access Key ID";
    case "secret_access_key":
      return "AWS Secret Access Key";
    case "session_token":
      return "AWS Session Token";
    default:
      return "API Key / Token";
  }
}

function CardGapStatus({ gap }: { gap: BundleGap | null }) {
  const gapLabel = useGapLabel();
  if (!gap) return null;
  return (
    <span className="inline-flex items-center gap-1.5 rounded-full bg-destructive/10 px-2 py-0.5 text-[11px] font-medium text-destructive">
      <StatusDot tone="gap" />
      {gapLabel(gap)}
    </span>
  );
}

export function ProviderConnectionSection({
  state,
  family,
  persisted,
  accounts,
  validationState,
  requestDefaults,
  preferredApp,
  openSurface,
  gap,
}: {
  state: ReturnType<typeof useProviderDraft>;
  family: ProviderFamilySpec;
  persisted: boolean;
  accounts: ReturnType<typeof useBundleModelCatalogs>["accounts"];
  validationState: ReturnType<typeof useProviderValidation>;
  requestDefaults: ProviderRequestDefaults | null;
  preferredApp?: CoreProviderApp;
  openSurface: (app: CoreProviderApp) => void;
  gap: BundleGap | null;
}) {
  const { t } = useTranslation();
  const { draft, setDraft } = state;
  const { validation, validationMessage } = validationState;
  const credentialProfile = profileById(family.credentialProfileId);
  const credentialSourceApp = credentialProfile?.app;
  const selectedAccount = accounts.find((a) => a.id === draft.accountId);
  const panel = useProviderPanel("connection");
  const commonEndpointEditable =
    family.endpointScope === "bundle" &&
    family.surfaces.some((surface) => {
      const profile = profileById(surface.profileId);
      return profile ? profileAllowsEndpointEditing(profile) : false;
    });
  const connectionSummary =
    [
      credentialProfile?.credentialPolicy.mode === "managed_account"
        ? selectedAccount
          ? managedAuthAccountLabel(selectedAccount)
          : null
        : null,
      commonEndpointEditable ? draft.endpoint.trim() || null : null,
      family.endpointScope === "surface" ? t("providerEdit.perAppAuth") : null,
      familyCredentialSlots(family).length > 0 && !gap ? t("providerEdit.keysReady") : null,
      t(
        draft.transport.timeoutSeconds ||
          draft.transport.streamFirstByteTimeoutSeconds ||
          draft.transport.streamIdleTimeoutSeconds
          ? "providerEdit.customTimeout"
          : "providerEdit.defaultTimeout",
      ),
    ]
      .filter(Boolean)
      .join(" · ") || null;

  return (
    <ConfigCard
      id="bundle-card-connection"
      title={t("providerBundle.cardConnection", {
        defaultValue: "上游连接",
      })}
      icon={<KeyRound className="h-4 w-4 text-muted-foreground" />}
      summary={connectionSummary}
      wrapSummary
      status={<CardGapStatus gap={gap} />}
      open={panel.open}
      onOpenChange={panel.setOpen}
    >
      <div className="space-y-5">
        {credentialProfile?.credentialPolicy.mode === "managed_account" ? (
          <div
            tabIndex={-1}
            id={bundleValidationFieldId({ field: "account" })}
            aria-invalid={matchesBundleValidationIssue(validation, "account")}
            aria-describedby={validation?.field === "account" ? "bundle-issue" : undefined}
            className={cn(
              matchesBundleValidationIssue(validation, "account") &&
                "rounded-md border border-destructive p-3",
            )}
          >
            <ManagedAccountSection
              providerType={credentialProfile.credentialPolicy.accountProviderType}
              selectedAccountId={draft.accountId || null}
              selectedAccountGeneration={draft.accountGeneration}
              buddyLoginSite={draft.buddyLoginSite}
              onBuddyLoginSiteChange={(buddyLoginSite) => {
                setDraft((current) => ({ ...current, buddyLoginSite }));
              }}
              onAccountSelect={(accountId) => {
                const account = accounts.find((item) => item.id === accountId);
                setDraft((current) => ({
                  ...current,
                  accountId: accountId ?? "",
                  accountGeneration: account?.authIdentityGeneration,
                }));
              }}
            />
            {matchesBundleValidationIssue(validation, "account") && validation ? (
              <p className="mt-2 text-xs text-destructive">{validationMessage(validation)}</p>
            ) : null}
          </div>
        ) : null}

        {familyCredentialSlots(family).length ? (
          <div className="grid gap-4 md:grid-cols-2">
            {familyCredentialSlots(family).map(({ logical, pointer }) => {
              const actualPointer =
                Object.keys(draft.secrets).find(
                  (slot) => slot === pointer || slot.endsWith(pointer.slice(pointer.lastIndexOf("/"))),
                ) ?? pointer;
              const secret = draft.secrets[actualPointer] ?? {
                configured: false,
                value: "",
                clear: false,
              };
              return (
                <BundleCredentialField
                  key={[draft.id, draft.expectedRevision, actualPointer].join(":")}
                  app={persisted ? credentialSourceApp : undefined}
                  bundleId={draft.id}
                  slot={actualPointer}
                  label={fieldLabel(logical)}
                  optional={logical === "session_token"}
                  secret={secret}
                  error={validation?.slot === actualPointer ? validationMessage(validation) : undefined}
                  onChange={(value) =>
                    setDraft((current) => ({
                      ...current,
                      secrets: { ...current.secrets, [actualPointer]: value },
                    }))
                  }
                />
              );
            })}
            {credentialProfile?.formComposition === "aws" ? (
              <div className="space-y-2">
                <Label htmlFor="bundle-field-awsRegion">AWS Region</Label>
                <Input
                  id={bundleValidationFieldId({ field: "awsRegion" })}
                  aria-invalid={matchesBundleValidationIssue(validation, "awsRegion")}
                  aria-describedby={validation?.field === "awsRegion" ? "bundle-issue" : undefined}
                  className={fieldErrorClass(matchesBundleValidationIssue(validation, "awsRegion"))}
                  value={draft.awsRegion}
                  onChange={(event) =>
                    setDraft({
                      ...draft,
                      awsRegion: event.target.value,
                    })
                  }
                />
              </div>
            ) : null}
          </div>
        ) : null}

        {commonEndpointEditable ? (
          <div className="space-y-2">
            <Label htmlFor="bundle-field-endpoint">{t("serverProviderForm.endpoint.url")}</Label>
            <Input
              id={bundleValidationFieldId({ field: "endpoint" })}
              aria-invalid={matchesBundleValidationIssue(validation, "endpoint")}
              aria-describedby={validation?.field === "endpoint" ? "bundle-issue" : undefined}
              type="url"
              placeholder="https://api.example.com/v1"
              className={fieldErrorClass(matchesBundleValidationIssue(validation, "endpoint"))}
              value={draft.endpoint}
              onChange={(event) => setDraft({ ...draft, endpoint: event.target.value })}
            />
          </div>
        ) : null}

        {/* The address lives on each Surface for this family. Say so and point at
                    it, rather than leaving a connection card that looks half-empty. */}
        {family.endpointScope === "surface" ? (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-dashed px-3 py-2.5">
            <span className="text-xs text-muted-foreground">
              {t("providerBundle.endpointPerSurfaceHint", {
                defaultValue: "该供应商的 API 地址与凭据在每个应用接口里单独配置。",
              })}
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-7 px-2 text-xs"
              onClick={() => {
                if (preferredApp) openSurface(preferredApp);
              }}
            >
              {t("providerBundle.goToSurfaces", {
                defaultValue: "前往应用接口",
              })}
              <ArrowRight className="ml-1 h-3.5 w-3.5" />
            </Button>
          </div>
        ) : null}

        <div className="space-y-2 border-t pt-4">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <Label>
              {t("providerBundle.connectionTimeouts", {
                defaultValue: "连接与超时",
              })}
            </Label>
            <span className="text-xs text-muted-foreground">
              {t("providerBundle.timeoutHint", {
                defaultValue: "留空即使用全局默认值",
              })}
            </span>
          </div>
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
                <Label
                  htmlFor={`provider-bundle-${key}`}
                  className="text-xs font-normal text-muted-foreground"
                >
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
                    placeholder={requestDefaults ? String(requestDefaults[defaultKey]) : undefined}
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
              </div>
            ))}
          </div>
        </div>
      </div>
    </ConfigCard>
  );
}
