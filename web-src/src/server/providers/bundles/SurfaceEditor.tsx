import { runtimeModelSummary } from "./modelPolicySummary";
import { BundleCredentialField } from "./BundleCredentialField";
import { PRIMARY_SECRET_SLOT } from "./bundleDraft";
import type { ProviderBundleView, ProviderRuntimePlan } from "@/lib/api/providers";
import { protocolLabel, authSchemeLabel, fieldErrorClass } from "./bundleFields";
import { DetailPopover } from "./DetailPopover";
import { APP_LABELS } from "./bundleApps";
import { toast } from "sonner";
import { Fragment } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { ChevronDown, Copy, Plus, Trash2 } from "lucide-react";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import type { ProviderCustomBinding } from "@/lib/api/providers";
import { copyText } from "@/lib/clipboard";
import { customPolicyForProfile, customAuthSchemesForProtocol, profileById } from "@/server/providerRegistry";
import { Switch } from "@/components/ui/switch";
import { SecretInput } from "@/server/ui/SecretInput";
import { cn } from "@/lib/utils";
import {
  updateSurfaceEndpoint,
  updateCustomProtocol,
  useRecommendedCustomAuth,
  type BundleHeaderDraft,
  type BundleSurfaceEditorDraft,
  type BundleValidationIssue,
} from "./bundleDraft";
import { bundleValidationFieldId, matchesBundleValidationIssue } from "./bundleValidation";
import { runtimeSummaryRows, type RuntimeSummaryRowId } from "./runtimeSummary";

function runtimeRowLabel(id: RuntimeSummaryRowId, t: TFunction): string {
  switch (id) {
    case "endpoint":
      return t("serverProviderForm.endpoint.url");
    case "protocol":
      return t("serverProviderForm.binding.upstreamProtocol");
    case "driver":
      return t("providerBundle.runtimeDriver", { defaultValue: "驱动" });
    case "model":
      return t("serverProviderForm.model.upstreamModel");
    case "timeout":
      return t("providerBundle.connectionTimeouts", {
        defaultValue: "连接与超时",
      });
    case "headers":
      return t("serverProviderForm.headers.title");
    case "region":
      return "AWS Region";
    default:
      return t("providerBundle.runtimeState", { defaultValue: "配置状态" });
  }
}

export function SurfaceEditor({
  saved,
  error,
  surface,
  validation,
  onChange,
  onFollowsChange,
}: {
  saved?: ProviderBundleView;
  error?: string;
  surface: BundleSurfaceEditorDraft;
  validation: BundleValidationIssue | null;
  onChange: (surface: BundleSurfaceEditorDraft) => void;
  /** Switches between the Provider's shared connection and one of its own. */
  onFollowsChange: (follows: boolean) => void;
}) {
  const { t } = useTranslation();
  const advanced = useProviderPanel(`advanced.${surface.app}`);
  const moreOptions = useProviderPanel(`moreOptions.${surface.app}`);
  const profile = profileById(surface.profileId);
  if (!profile) return null;
  const customPolicy = customPolicyForProfile(profile);
  const customCredentialLabel = t("providerBundle.apiKey");
  const headers = surface.headers.filter((header) => !header.removed);
  const updateDriverOptions = (patch: Partial<BundleSurfaceEditorDraft["driverOptions"]>) =>
    onChange({
      ...surface,
      driverOptions: { ...surface.driverOptions, ...patch },
    });
  const updateHeader = (id: string, patch: Partial<BundleHeaderDraft>) =>
    onChange({
      ...surface,
      headers: surface.headers.map((item) => (item.id === id ? { ...item, ...patch } : item)),
    });

  return (
    <div className="space-y-5 pt-3">
      {profile.formComposition === "custom" && customPolicy ? (
        <div className="space-y-4">
          <div className="grid gap-4 md:grid-cols-2">
            <div className="space-y-2">
              <Label htmlFor={"bundle-protocol-" + surface.app}>
                {t("serverProviderForm.binding.upstreamProtocol")}
              </Label>
              <Select
                value={surface.customBinding?.upstreamProtocol}
                onValueChange={(upstreamProtocol) =>
                  onChange({
                    ...updateCustomProtocol(
                      surface,
                      upstreamProtocol as ProviderCustomBinding["upstreamProtocol"],
                    ),
                    protocolMode: undefined,
                  })
                }
              >
                <SelectTrigger id={"bundle-protocol-" + surface.app}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {customPolicy.protocols.map((protocol) => (
                    <SelectItem key={protocol} value={protocol}>
                      {protocolLabel(protocol)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <label className="flex min-w-0 items-start gap-3 self-end rounded-md border px-3 py-2 md:min-h-10">
              <span className="min-w-0 flex-1">
                <span className="block text-sm">{t("providerSetup.ownConnection")}</span>
                <span className="block text-xs text-muted-foreground">
                  {t("providerSetup.ownConnectionHint")}
                </span>
              </span>
              <Switch
                id={`surface-${surface.app}-own-connection`}
                checked={!surface.follows}
                onCheckedChange={(own) => onFollowsChange(!own)}
              />
            </label>
            {!surface.follows && <>
            <div className="space-y-2 md:col-span-2">
              <Label htmlFor={`bundle-field-endpoint-${surface.app}`}>
                {t("serverProviderForm.endpoint.url")}
              </Label>
              <Input
                id={bundleValidationFieldId({ field: "endpoint", surface: surface.app })}
                aria-invalid={matchesBundleValidationIssue(validation, "endpoint", surface.app)}
                aria-describedby={
                  matchesBundleValidationIssue(validation, "endpoint", surface.app)
                    ? "bundle-issue"
                    : undefined
                }
                type="url"
                placeholder="https://api.example.com/v1"
                className={fieldErrorClass(matchesBundleValidationIssue(validation, "endpoint", surface.app))}
                value={surface.endpoint}
                onChange={(event) => onChange(updateSurfaceEndpoint(surface, event.target.value))}
              />
            </div>
            <div className="space-y-2 md:col-span-2">
              <BundleCredentialField
                key={[surface.app, saved?.revision].join(":")}
                fieldId={bundleValidationFieldId({ field: "surfaceSecret", surface: surface.app })}
                label={customCredentialLabel}
                optional={false}
                error={
                  matchesBundleValidationIssue(validation, "surfaceSecret", surface.app) ? error : undefined
                }
                bundleId={saved?.surfaces[surface.app]?.provider.id ?? ""}
                app={
                  saved?.surfaces[surface.app]?.credentialSlots.includes(PRIMARY_SECRET_SLOT)
                    ? surface.app
                    : undefined
                }
                slot={PRIMARY_SECRET_SLOT}
                secret={surface.secret}
                onChange={(secret) => onChange({ ...surface, secret })}
              />
            </div>
            </>}
          </div>

          <p className="text-xs text-muted-foreground">
            {t(
              surface.authMode === "recommended"
                ? "providerBundle.authAutomatic"
                : "providerBundle.authPreserved",
            )}
          </p>
          <Collapsible open={advanced.open} onOpenChange={advanced.setOpen}>
            <CollapsibleTrigger asChild>
              <Button type="button" variant="ghost" size="sm">
                <ChevronDown className="mr-1.5 h-3.5 w-3.5" />
                {t("providerBundle.authAdvanced")}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="space-y-4 pt-3">
              <p className="text-xs text-muted-foreground">{t("providerBundle.authAdvancedHint")}</p>
              <div className="grid gap-4 md:grid-cols-2">
                <div className="space-y-2">
                  <Label htmlFor={`bundle-field-customBinding-${surface.app}`}>
                    {t("serverProviderForm.binding.authScheme")}
                  </Label>
                  <Select
                    value={
                      surface.authMode === "recommended" ? "recommended" : surface.customBinding?.authScheme
                    }
                    onValueChange={(authScheme) => {
                      if (authScheme === "recommended") {
                        onChange(useRecommendedCustomAuth(surface));
                        return;
                      }
                      const typedAuthScheme = authScheme as ProviderCustomBinding["authScheme"];
                      const requiresField =
                        typedAuthScheme === "custom_header" || typedAuthScheme === "query";
                      onChange({
                        ...surface,
                        authMode: "manual",
                        customBinding: {
                          ...(surface.customBinding ?? {
                            upstreamProtocol: customPolicy
                              .protocols[0]! as ProviderCustomBinding["upstreamProtocol"],
                          }),
                          authScheme: typedAuthScheme,
                        },
                        driverOptions: {
                          ...surface.driverOptions,
                          apiKeyField: requiresField
                            ? surface.driverOptions.apiKeyField ||
                              (typedAuthScheme === "query" ? "key" : "x-api-key")
                            : undefined,
                        },
                      });
                    }}
                  >
                    <SelectTrigger
                      id={bundleValidationFieldId({ field: "customBinding", surface: surface.app })}
                      aria-invalid={matchesBundleValidationIssue(validation, "customBinding", surface.app)}
                      aria-describedby={
                        matchesBundleValidationIssue(validation, "customBinding", surface.app)
                          ? "bundle-issue"
                          : undefined
                      }
                      className={fieldErrorClass(
                        matchesBundleValidationIssue(validation, "customBinding", surface.app),
                      )}
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="recommended">{t("providerBundle.authRecommended")}</SelectItem>
                      {customAuthSchemesForProtocol(profile, surface.customBinding!.upstreamProtocol).map(
                        (scheme) => (
                          <SelectItem key={scheme} value={scheme}>
                            {authSchemeLabel(scheme, surface.customBinding!.upstreamProtocol)}
                          </SelectItem>
                        ),
                      )}
                    </SelectContent>
                  </Select>
                </div>
                {surface.customBinding?.authScheme === "custom_header" ||
                surface.customBinding?.authScheme === "query" ? (
                  <div className="space-y-2">
                    <Label htmlFor={`bundle-field-authField-${surface.app}`}>
                      {surface.customBinding.authScheme === "query"
                        ? t("providerBundle.queryParameter", {
                            defaultValue: "API Key 查询参数名",
                          })
                        : t("providerBundle.authHeader", {
                            defaultValue: "API Key Header 名称",
                          })}
                    </Label>
                    <Input
                      id={bundleValidationFieldId({ field: "authField", surface: surface.app })}
                      aria-invalid={matchesBundleValidationIssue(validation, "authField", surface.app)}
                      aria-describedby={
                        matchesBundleValidationIssue(validation, "authField", surface.app)
                          ? "bundle-issue"
                          : undefined
                      }
                      value={surface.driverOptions.apiKeyField ?? ""}
                      placeholder={surface.customBinding.authScheme === "query" ? "key" : "x-api-key"}
                      onChange={(event) => updateDriverOptions({ apiKeyField: event.target.value })}
                    />
                  </div>
                ) : null}
              </div>
              {surface.customBinding?.authScheme === "query" ? (
                <p className="text-xs text-amber-700 dark:text-amber-400">{t("providerBundle.authQueryWarning")}</p>
              ) : null}
              {/* A table, not a stack of loose input pairs: header rows are two columns of
              the same shape repeated, and a header row makes that readable at a glance. */}
              <div
                tabIndex={-1}
                id={bundleValidationFieldId({ field: "headers", surface: surface.app })}
                aria-invalid={matchesBundleValidationIssue(validation, "headers", surface.app)}
                aria-describedby={
                  matchesBundleValidationIssue(validation, "headers", surface.app)
                    ? "bundle-issue"
                    : undefined
                }
                className={cn(
                  "space-y-2 rounded-md",
                  fieldErrorClass(matchesBundleValidationIssue(validation, "headers", surface.app)),
                )}
              >
                <Label>{t("serverProviderForm.headers.title")}</Label>
                <div className="overflow-hidden rounded-md border">
                  {headers.length ? (
                    <div className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_2.25rem] items-center gap-2 border-b bg-muted/40 px-2 py-1.5 text-xs text-muted-foreground">
                      <span>
                        {t("providerBundle.headerName", {
                          defaultValue: "名称",
                        })}
                      </span>
                      <span>
                        {t("providerBundle.headerValue", {
                          defaultValue: "值",
                        })}
                      </span>
                      <span />
                    </div>
                  ) : null}
                  {headers.map((header) => (
                    <div
                      key={header.id}
                      className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)_2.25rem] items-center gap-2 border-b px-2 py-2"
                    >
                      <Input
                        className="h-9"
                        value={header.name}
                        placeholder="x-header-name"
                        aria-label={t("providerBundle.headerName", {
                          defaultValue: "名称",
                        })}
                        onChange={(event) => updateHeader(header.id, { name: event.target.value })}
                      />
                      <SecretInput
                        className="h-9"
                        value={header.value}
                        placeholder={header.configured ? "••••••••" : undefined}
                        aria-label={t("providerBundle.headerValue", {
                          defaultValue: "值",
                        })}
                        onChange={(event) => updateHeader(header.id, { value: event.target.value })}
                      />
                      <Button
                        type="button"
                        size="icon"
                        variant="ghost"
                        className="h-9 w-9"
                        title={t("common.delete")}
                        aria-label={t("common.delete")}
                        onClick={() => updateHeader(header.id, { removed: true })}
                      >
                        <Trash2 className="h-4 w-4" />
                      </Button>
                    </div>
                  ))}
                  <button
                    type="button"
                    className="flex w-full items-center gap-2 px-3 py-2 text-xs text-muted-foreground transition-colors hover:bg-muted/40 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                    onClick={() =>
                      onChange({
                        ...surface,
                        headers: [
                          ...surface.headers,
                          {
                            id: crypto.randomUUID(),
                            name: "",
                            configured: false,
                            value: "",
                            removed: false,
                          },
                        ],
                      })
                    }
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {headers.length
                      ? t("common.add")
                      : t("providerBundle.headersEmpty", {
                          defaultValue: "添加自定义请求头",
                        })}
                  </button>
                </div>
              </div>

              <Collapsible open={moreOptions.open} onOpenChange={moreOptions.setOpen}>
                <CollapsibleTrigger asChild>
                  <Button type="button" variant="ghost" size="sm" className="h-8 px-2 text-xs">
                    <ChevronDown className="mr-1.5 h-3.5 w-3.5" />
                    {t("providerBundle.moreOptions", {
                      defaultValue: "更多选项",
                    })}
                  </Button>
                </CollapsibleTrigger>
                <CollapsibleContent className="pt-3">
                  <div className="space-y-2">
                    <Label htmlFor={`surface-${surface.app}-user-agent`}>
                      {t("serverProviderForm.usage.customUserAgent")}
                    </Label>
                    <Input
                      id={`surface-${surface.app}-user-agent`}
                      value={surface.driverOptions.customUserAgent ?? ""}
                      onChange={(event) =>
                        updateDriverOptions({
                          customUserAgent: event.target.value,
                        })
                      }
                    />
                  </div>
                </CollapsibleContent>
              </Collapsible>
            </CollapsibleContent>
          </Collapsible>
        </div>
      ) : null}
    </div>
  );
}

export function SurfaceRuntimeDetails({ surface }: { surface: BundleSurfaceEditorDraft }) {
  const { t } = useTranslation();
  const runtime = surface.runtime;
  if (!runtime) return null;
  const label = APP_LABELS[surface.app] + " API · " + t("providerBundle.savedRuntime");
  return (
    <>
      {runtime.configurationState !== "ready" && (
        <span role="status" className="text-xs text-amber-700 dark:text-amber-400">
          {t("providerBundle.runtimeState")} · {runtime.configurationState}
        </span>
      )}
      <DetailPopover label={label}>
        <RuntimeSummary runtime={runtime} app={surface.app} />
      </DetailPopover>
    </>
  );
}

function RuntimeSummary({ runtime, app }: { runtime: ProviderRuntimePlan; app: BundleSurfaceEditorDraft["app"] }) {
  const { t } = useTranslation();
  const runtimeJson = useProviderPanel(`runtimeJson.${app}`);
  const json = JSON.stringify(runtime, null, 2);
  return (
    <div className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-medium">
          {profileById(runtime.profileId)?.label} · {t("providerBundle.savedRuntime")}
        </span>
        <div className="flex items-center gap-1">
          <Button
            type="button"
            size="sm"
            variant="ghost"
            className="h-7 px-2 text-xs"
            aria-pressed={runtimeJson.open}
            onClick={() => runtimeJson.setOpen(!runtimeJson.open)}
          >
            {runtimeJson.open ? t("providerBundle.runtimeTable", { defaultValue: "摘要" }) : "JSON"}
          </Button>
          <Button
            type="button"
            size="icon"
            variant="ghost"
            className="h-7 w-7"
            title={t("common.copy")}
            aria-label={t("common.copy")}
            onClick={() => void copyText(json).then(
              () => toast.success(t("connection.copied")),
              () => toast.error(t("connection.copyFailed")),
            )}
          >
            <Copy className="h-3.5 w-3.5" />
          </Button>
        </div>
      </div>
      {runtimeJson.open ? (
        <pre className="max-h-80 overflow-auto rounded-md border bg-background p-3 font-mono text-xs leading-relaxed">
          {json}
        </pre>
      ) : (
        <dl className="grid gap-x-4 gap-y-1.5 text-xs sm:grid-cols-[minmax(0,7rem)_minmax(0,1fr)]">
          {runtimeSummaryRows(runtime)
            .filter((row) => row.value != null || (row.id !== "headers" && row.id !== "region"))
            .map((row) => (
              <Fragment key={row.id}>
                <dt className="text-muted-foreground">{runtimeRowLabel(row.id, t)}</dt>
                <dd className="min-w-0 break-all font-mono">
                  {row.value == null ? (
                    <span className="font-sans text-muted-foreground">
                      {row.id === "model"
                        ? runtimeModelSummary(runtime.modelPolicy, t)
                        : t("providerBundle.runtimeUnset", {
                            defaultValue: "默认",
                          })}
                    </span>
                  ) : row.id === "protocol" ? (
                    protocolLabel(row.value)
                  ) : (
                    row.value
                  )}
                </dd>
              </Fragment>
            ))}
        </dl>
      )}
    </div>
  );
}
