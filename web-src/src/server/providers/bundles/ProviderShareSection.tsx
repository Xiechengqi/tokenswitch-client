import { grantMediaOperationLabel } from "@/lib/grant-capability-preview";
import { memo, useMemo, type Dispatch, type SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import { Copy, Share2 } from "lucide-react";
import { toast } from "sonner";

import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { ShareSubheading } from "@/components/providers/ShareSubheading";
import { ShareUserGrantsEditor } from "@/components/providers/ShareUserGrantsEditor";
import { SubdomainGeneratorButton } from "@/components/SubdomainGeneratorButton";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { shareApi, type ShareRecord, type ShareUserPolicy } from "@/lib/api/share";
import { useIsTenant } from "@/lib/workspaceScope";
import { canInvite, copySavedInvitation } from "./ShareInvitation";
import { copyText } from "@/lib/clipboard";
import { cn } from "@/lib/utils";
import { buildShareUserGrants, SHARE_TOKEN_PRESETS } from "@/utils/shareFormUtils";
import { fmtInt, getLocaleFromLanguage } from "@/components/usage/format";
import { DEFAULT_PARALLEL_LIMIT, formatShareExpiry, formatShareTokens } from "@/utils/shareUtils";
import {
  BUNDLE_SHARE_EXPIRY_PRESETS,
  GROK_MEDIA_OPERATIONS,
  shareAccessSummary,
  shareLimitInput,
  shareLimitState,
  isValidShareSlug,
  bundleShareGrantHandlers,
  type bundleShareLimits,
  type ProviderBundleShareDraft,
} from "./bundleShare";
import { ConfigCard } from "./ConfigCard";

function positiveShareLimit(value: string): number | undefined {
  const parsed = shareLimitInput(value);
  return typeof parsed === "number" ? parsed : undefined;
}

function defaultBundleUserPolicy(draft: ProviderBundleShareDraft): ShareUserPolicy {
  const expiryPreset = BUNDLE_SHARE_EXPIRY_PRESETS.find((preset) => preset.value === draft.expiry);
  const currentExpiry =
    draft.expiry === "current" && draft.baseline?.expiresAt ? Date.parse(draft.baseline.expiresAt) : Number.NaN;
  return {
    tokenLimit: positiveShareLimit(draft.tokenLimit),
    tokenPeriod: "lifetime",
    expiresAt: expiryPreset
      ? Date.now() + expiryPreset.seconds * 1000
      : Number.isFinite(currentExpiry)
        ? currentExpiry
        : undefined,
  };
}

/**
 * Private or public, as one choice. Public means any signed-in Router user may
 * call with their own token; it is never anonymous.
 */
function ShareAccessModeField({
  value,
  ownerOnly,
  onChange,
  disabled,
  error,
}: {
  value: boolean;
  ownerOnly: boolean;
  onChange: (freeAccess: boolean) => void;
  disabled?: boolean;
  /** Why the Router refused this access mode, shown under the choice. */
  error?: string | null;
}) {
  const { t } = useTranslation();
  const options = [
    { id: false, label: t("share.freeAccess.private") },
    { id: true, label: t("share.freeAccess.public") },
  ];
  return (
    <div className="space-y-1.5">
      <div
        role="radiogroup"
        aria-labelledby="bundle-share-access-title"
        aria-describedby={error ? "bundle-share-access-error" : undefined}
        aria-invalid={error ? true : undefined}
        className="inline-grid h-9 grid-cols-2 gap-0.5 rounded-md border border-border-default bg-muted/40 p-0.5"
        onKeyDown={(event) => {
          if (disabled || !["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
          event.preventDefault();
          onChange(!value);
          (
            event.currentTarget.querySelector(`[data-access="${!value}"]`) as HTMLButtonElement | null
          )?.focus();
        }}
      >
        {options.map((option) => {
          const selected = option.id === value;
          return (
            <button
              key={String(option.id)}
              type="button"
              role="radio"
              data-access={String(option.id)}
              aria-checked={selected}
              tabIndex={selected ? 0 : -1}
              disabled={disabled}
              onClick={() => onChange(option.id)}
              className={cn(
                "rounded px-4 text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50",
                selected
                  ? "bg-background text-foreground shadow-sm"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              {option.label}
            </button>
          );
        })}
      </div>
      <p className="text-xs text-muted-foreground">
        {t(ownerOnly ? "share.ownerOnly.restore" : value ? "share.freeAccess.publicHint" : "share.freeAccess.privateHint")}
      </p>
      {error ? (
        <p id="bundle-share-access-error" role="alert" className="text-xs text-destructive">
          {error}
        </p>
      ) : null}
    </div>
  );
}

export const ProviderShareSection = memo(function ProviderShareSection({
  initialEmail,
  limits: { saved, next, resume },
  syncStatus,
  loading,
  draft,
  grokMedia,
  onChange,
  ownerEmail,
  shareUrl,
  existingShare,
  subdomainError,
  onConnect,
  disabled = false,
  accessError,
  onAccessErrorDismiss,
}: {
  initialEmail?: string;
  limits: ReturnType<typeof bundleShareLimits>;
  syncStatus: string;
  loading: boolean;
  draft: ProviderBundleShareDraft;
  grokMedia: boolean;
  /**
   * A state setter, not a plain callback: ShareUserGrantsEditor reports a
   * grant change and its usage-edit change through two callbacks in the same
   * tick, so both updates must be applied functionally or the second one
   * overwrites the first from a stale draft.
   */
  onChange: Dispatch<SetStateAction<ProviderBundleShareDraft>>;
  ownerEmail: string;
  shareUrl?: string | null;
  existingShare?: ShareRecord;
  subdomainError?: string | null;
  onConnect?: () => void;
  disabled?: boolean;
  /** A Router refusal of the access mode, shown beside the access field. */
  accessError?: string | null;
  onAccessErrorDismiss?: () => void;
}) {
  const { t, i18n } = useTranslation();
  const panel = useProviderPanel("share");
  const tenant = useIsTenant();
  const invitationFor = (email: string) => {
    if (tenant || draft.freeAccess || !existingShare || existingShare.id !== draft.baseline?.shareId ||
        existingShare.configRevision !== draft.baseline.configRevision || !canInvite(existingShare, email)) return;
    return () => void copySavedInvitation(existingShare, email, t);
  };
  const routerManagedEmails = useMemo(
    () =>
      new Set(
        Object.values(draft.userGrants)
          .filter((grant) => grant.active !== false && grant.manager === "routerShareMarket")
          .map((grant) => grant.email.trim().toLowerCase()),
      ),
    [draft.userGrants],
  );
  const normalizedOwnerEmail = ownerEmail.trim().toLowerCase();
  const defaultUserPolicy = useMemo(
    () => defaultBundleUserPolicy(draft),
    [draft.expiry, draft.tokenLimit, draft.baseline],
  );
  const displayedUserGrants = useMemo(
    () =>
      buildShareUserGrants({
        source: draft.userGrants,
        ownerEmail: normalizedOwnerEmail,
        aclEmails: Object.values(draft.userGrants)
          .filter((grant) => grant.active !== false && (grant.role === "shareto" || grant.role?.startsWith("token_market")))
          .map((grant) => grant.email),
        defaultPolicy: defaultUserPolicy,
      }),
    [defaultUserPolicy, draft.userGrants, normalizedOwnerEmail],
  );
  const slug = draft.subdomain.trim();
  const sale = existingShare?.marketSale;
  const buyers = sale?.affectedBuyers ?? 0;
  const ownerOnlyLocked = !existingShare?.ownerOnly && !draft.ownerOnly && (
    buyers > 0 || sale?.daily.status === "active" || sale?.token.status === "active" ||
    Object.values(existingShare?.userGrants ?? {}).some(
      g => g.active !== false && (g.manager === "routerShareMarket" || g.role === "token_market"),
    )
  );
  // An edit made before the buyer count arrived stays editable, so it can be undone.
  const slugChanged = Boolean(existingShare?.shareSlug && slug && slug !== existingShare.shareSlug);
  const slugLocked = buyers > 0 && !slugChanged;
  const slugError = !slugLocked && (subdomainError || (slug && !isValidShareSlug(slug) && t("share.validation.invalidShareSlug")));
  const slugHint = buyers > 0
    ? t("providerBundle.shareAddressBuyers", { count: buyers })
    : slugChanged
      ? t("providerBundle.shareAddressChange")
      : null;
  const slugNoteId = slugError ? "bundle-share-subdomain-error" : slugHint ? "bundle-share-subdomain-note" : undefined;
  const {
    onChange: updateUserGrants,
    onUsageEditsChange: updateUserUsageEdits,
    onValueUsageInitializationsChange: updateValueUsageInitializations,
  } = useMemo(() => bundleShareGrantHandlers(onChange), [onChange]);
  const updateDraft = (patch: Partial<ProviderBundleShareDraft>) =>
    onChange((current) => ({ ...current, ...patch }));
  const tokenLimitValue = shareLimitState(draft.tokenLimit, draft.baseline?.tokenLimit);
  const count = (n: number) => fmtInt(n, getLocaleFromLanguage(i18n.language));
  const tokenLimitInvalid = tokenLimitValue === "invalid";
  const parallelLimitState = shareLimitState(draft.parallelLimit, draft.baseline?.parallelLimit);
  const parallelLimitInvalid = parallelLimitState === "invalid";
  // A stored 0 still saves untouched; it is flagged so the owner fixes it.
  const tokenLimitLegacy = tokenLimitValue === "legacy";
  const parallelLimitLegacy = parallelLimitState === "legacy";
  const currentExpiryParsed =
    draft.baseline?.expiresAt && draft.baseline.expiry === "current" ? Date.parse(draft.baseline.expiresAt) : Number.NaN;
  const currentExpiryMs = Number.isFinite(currentExpiryParsed) ? currentExpiryParsed : undefined;

  return (
    <ConfigCard
      id="bundle-card-share"
      open={panel.open}
      onOpenChange={panel.setOpen}
      wrapSummary
      summary={
        loading
          ? syncStatus
          : [
              !draft.enabled && t(draft.baseline ? "providerEdit.paused" : "providerEdit.noShare"),
              (draft.enabled || draft.baseline) && t(shareAccessSummary(draft)),
              (draft.enabled || draft.baseline) &&
                t("providerEdit.grants", {
                  count: Object.values(displayedUserGrants).filter(
                    (g) => g.active !== false && (g.role === "shareto" || g.role?.startsWith("token_market")),
                  ).length,
                }),
              (draft.enabled || draft.baseline) &&
                t("providerEdit.concurrent", {
                  value: draft.parallelLimit.trim() || t("providerEdit.unlimited"),
                }),
              syncStatus,
            ]
              .filter(Boolean)
              .join(" · ")
      }
      title={t("provider.share.sectionTitle", { defaultValue: "接入与授权" })}
      icon={<Share2 className="h-4 w-4" />}
    >
      {loading ? null : draft.enabled || draft.baseline ? (
        <div className="grid min-w-0 grid-cols-1 gap-4 md:grid-cols-2 [&>*]:min-w-0">
          {saved.stopped && (
            <div role="status" className="rounded-md border border-destructive/50 bg-destructive/5 p-3 text-sm text-destructive [overflow-wrap:anywhere] md:col-span-2">
              {saved.exhausted && <p>{t("shareLimits.quota")}</p>}
              {saved.exhausted && saved.limit != null && <p>{t("shareLimits.total", { used: count(saved.used), limit: count(saved.limit) })}</p>}
              {saved.expired && <p>{t("shareLimits.expiry", { date: Number.isFinite(saved.expiry) ? formatShareExpiry(saved.expiry, i18n.language, true) : "" })}</p>}
              {!resume && next.exhausted && <p>{t("shareLimits.raise")}</p>}
              {!resume && next.expired && <p>{t("shareLimits.extendHint")}</p>}
              {draft.enabled && <p>{t(resume ? "shareLimits.ready" : "shareLimits.fix")}</p>}
            </div>
          )}
          {!draft.enabled && (
            <p className="text-xs text-muted-foreground md:col-span-2">{t("providerEdit.pausedHint")}</p>
          )}
          {shareUrl ? (
            <div className="space-y-2 md:col-span-2">
              <Label htmlFor="bundle-share-host">
                {t("share.subdomain")}
              </Label>
              <p className="text-xs text-muted-foreground">{t("share.endpointHint")}</p>
              <div
                id="bundle-share-host"
                className="flex min-h-10 items-center gap-2 rounded-lg border border-border/60 bg-muted/30 px-3 py-2"
              >
                <p className="min-w-0 flex-1 truncate font-mono text-sm">{shareUrl}</p>
                <Button
                  type="button"
                  size="icon"
                  variant="ghost"
                  className="h-8 w-8 shrink-0"
                  title={t("common.copy")}
                  aria-label={t("common.copy")}
                  onClick={() => void copyText(shareUrl)}
                >
                  <Copy className="h-4 w-4" />
                </Button>
                {onConnect && <Button type="button" size="sm" variant="outline" onClick={onConnect}>
                  {t("connection.connect")}
                </Button>}
              </div>
            </div>
          ) : null}
          <div className="space-y-2">
            <Label htmlFor="bundle-share-subdomain">
              {t("share.shareSlug")}
            </Label>
            <div className="flex items-center gap-2">
              <Input
                id="bundle-share-subdomain"
                placeholder={t("bundleActions.automatic")}
                value={draft.subdomain}
                disabled={disabled || slugLocked}
                aria-invalid={!!slugError}
                aria-describedby={slugNoteId}
                className={cn(slugError && "border-destructive")}
                onChange={(event) => updateDraft({ subdomain: event.target.value })}
              />
              <SubdomainGeneratorButton
                embedded={false}
                disabled={disabled || buyers > 0}
                onGenerated={(subdomain) => updateDraft({ subdomain })}
                onError={(message) => toast.error(message)}
                suggest={() => shareApi.suggestShareSlug()}
              />
            </div>
            {slugNoteId && (
              <p
                id={slugNoteId}
                role={slugError ? "alert" : undefined}
                className={cn("text-xs", slugError ? "text-destructive" : slugLocked ? "text-muted-foreground" : "text-warning")}
              >
                {slugError || slugHint}
              </p>
            )}
          </div>
          <div className="space-y-2 md:col-span-2">
            <Label htmlFor="bundle-share-description">
              {t("provider.share.description", { defaultValue: "描述" })}
            </Label>
            <Input
              id="bundle-share-description"
              value={draft.description}
              onChange={(event) => updateDraft({ description: event.target.value })}
            />
          </div>
          {grokMedia && draft.baseline?.legacyGrokMediaPolicy && (
            <fieldset className="space-y-2 md:col-span-2">
              <legend className="text-sm font-medium">{t("grokOauth.shareMediaPolicy")}</legend>
              {GROK_MEDIA_OPERATIONS.map(([key, operation]) => (
                <div key={key} className="flex items-center justify-between gap-3">
                  <Label htmlFor={`bundle-share-${key}`}>{grantMediaOperationLabel(operation)}</Label>
                  <Switch
                    id={`bundle-share-${key}`}
                    checked={draft.grokMediaPolicy[key]}
                    onCheckedChange={(enabled) =>
                      onChange((current) => ({
                        ...current,
                        grokMediaPolicy: { ...current.grokMediaPolicy, [key]: enabled },
                      }))
                    }
                  />
                </div>
              ))}
            </fieldset>
          )}
          {/* Outside in: who may call, the Share-wide limits, then each user's own. */}
          <div className="space-y-3 border-t border-border-default/70 pt-4 md:col-span-2">
            <ShareSubheading id="bundle-share-access-title" title={t("share.freeAccess.title")} />
            <ShareAccessModeField
              value={draft.freeAccess}
              ownerOnly={draft.ownerOnly}
              disabled={disabled}
              error={accessError}
              onChange={(freeAccess) => {
                onAccessErrorDismiss?.();
                updateDraft({ freeAccess });
              }}
            />
            <div className="flex items-start gap-3">
              <div className="min-w-0 flex-1 space-y-1 [overflow-wrap:anywhere]">
                <Label htmlFor="bundle-share-owner-only">{t("share.ownerOnly.title")}</Label>
                <p id="bundle-share-owner-only-hint" className="text-xs text-muted-foreground">
                  {t(ownerOnlyLocked ? "share.ownerOnly.market" : "share.ownerOnly.hint")}
                </p>
              </div>
              <Switch
                id="bundle-share-owner-only"
                aria-describedby="bundle-share-owner-only-hint"
                checked={draft.ownerOnly}
                disabled={disabled || ownerOnlyLocked}
                onCheckedChange={(ownerOnly) => {
                  onAccessErrorDismiss?.();
                  updateDraft({ ownerOnly });
                }}
              />
            </div>
          </div>
          <div className="space-y-3 border-t border-border-default/70 pt-4 md:col-span-2">
            <ShareSubheading
              title={t("provider.share.limitsTitle")}
              description={t("provider.share.limitsHint")}
            />
            <div className="grid min-w-0 grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 [&>*]:min-w-0">
              <div className="space-y-2">
                <Label htmlFor="bundle-share-token-limit">{t("share.tokenLimit")}</Label>
                <Input
                  id="bundle-share-token-limit"
                  type="number"
                  min={1}
                  step={1}
                  placeholder={t("share.unlimited")}
                  aria-invalid={tokenLimitInvalid || undefined}
                  aria-describedby="bundle-share-token-limit-note"
                  className={cn(tokenLimitInvalid && "border-destructive")}
                  value={draft.tokenLimit}
                  onChange={(event) => updateDraft({ tokenLimit: event.target.value })}
                />
                <div className="flex flex-wrap gap-1.5">
                  <Button
                    type="button"
                    variant={draft.tokenLimit === "" ? "secondary" : "outline"}
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => updateDraft({ tokenLimit: "" })}
                  >
                    {t("share.unlimited")}
                  </Button>
                  {SHARE_TOKEN_PRESETS.map((preset) => (
                    <Button
                      key={preset}
                      type="button"
                      variant={draft.tokenLimit === String(preset) ? "secondary" : "outline"}
                      size="sm"
                      className="h-7 px-2 text-xs"
                      onClick={() => updateDraft({ tokenLimit: String(preset) })}
                    >
                      {formatShareTokens(preset, i18n.language)}
                    </Button>
                  ))}
                </div>
                <p
                  id="bundle-share-token-limit-note"
                  className={cn(
                    "text-xs",
                    tokenLimitInvalid
                      ? "text-destructive"
                      : tokenLimitLegacy
                        ? "text-warning"
                        : "text-muted-foreground",
                  )}
                >
                  {tokenLimitInvalid
                    ? t("provider.share.limitInvalid")
                    : tokenLimitLegacy
                      ? t("provider.share.limitLegacyZero")
                      : typeof tokenLimitValue === "number"
                        ? t("share.userLimit.tokenEcho", {
                            value: formatShareTokens(tokenLimitValue, i18n.language),
                          })
                        : t("provider.share.tokenLimitHint")}
                </p>
                {draft.baseline && (
                  <div className="space-y-1 text-xs text-muted-foreground">
                    <div className="flex flex-wrap items-center gap-2">
                      <span>{t("bundleActions.used")} {count(saved.used)}
                        {typeof tokenLimitValue === "number" && ` (${Number((saved.used * 100 / tokenLimitValue).toFixed(1))}%)`}
                      </span>
                      {draft.clearTotal && <span>{t("shareLimits.clearing")}</span>}
                      {saved.used > 0 && <Button type="button" size="sm" variant="outline"
                        onClick={() => updateDraft({ clearTotal: draft.clearTotal ? undefined : true })}>
                        {t(draft.clearTotal ? "shareLimits.undo" : "shareLimits.clear")}
                      </Button>}
                    </div>
                    {saved.used > 0 && <p>{t("shareLimits.clearHint")}</p>}
                  </div>
                )}
              </div>
              <div className="space-y-2">
                <Label htmlFor="bundle-share-parallel-limit">{t("share.parallelLimit")}</Label>
                <Input
                  id="bundle-share-parallel-limit"
                  type="number"
                  min={1}
                  step={1}
                  placeholder={t("share.unlimited")}
                  aria-invalid={parallelLimitInvalid || undefined}
                  aria-describedby={
                    parallelLimitInvalid || parallelLimitLegacy
                      ? "bundle-share-parallel-limit-error"
                      : undefined
                  }
                  className={cn(parallelLimitInvalid && "border-destructive")}
                  value={draft.parallelLimit}
                  onChange={(event) => updateDraft({ parallelLimit: event.target.value })}
                />
                <div className="flex flex-wrap gap-1.5">
                  <Button
                    type="button"
                    variant={draft.parallelLimit === "" ? "secondary" : "outline"}
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => updateDraft({ parallelLimit: "" })}
                  >
                    {t("share.unlimited")}
                  </Button>
                  <Button
                    type="button"
                    variant={draft.parallelLimit === String(DEFAULT_PARALLEL_LIMIT) ? "secondary" : "outline"}
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() =>
                      updateDraft({
                        parallelLimit: String(DEFAULT_PARALLEL_LIMIT),
                      })
                    }
                  >
                    {DEFAULT_PARALLEL_LIMIT}
                  </Button>
                </div>
                {parallelLimitInvalid ? (
                  <p id="bundle-share-parallel-limit-error" className="text-xs text-destructive">
                    {t("provider.share.limitInvalid")}
                  </p>
                ) : parallelLimitLegacy ? (
                  <p id="bundle-share-parallel-limit-error" className="text-xs text-warning">
                    {t("provider.share.limitLegacyZero")}
                  </p>
                ) : null}
              </div>
              <div className="space-y-2 sm:col-span-2 lg:col-span-1">
                <Label id="bundle-share-expiry-label">{t("share.expiration")}</Label>
                <Select
                  value={draft.expiry}
                  onValueChange={(expiry) =>
                    updateDraft({
                      expiry: expiry as ProviderBundleShareDraft["expiry"],
                    })
                  }
                >
                  <SelectTrigger
                    className="h-auto min-h-9 whitespace-normal text-left [&>span]:min-w-0 [&>span]:line-clamp-none [&>span]:[overflow-wrap:anywhere]"
                    id="bundle-share-expiry"
                    aria-labelledby="bundle-share-expiry-label"
                    aria-describedby="bundle-share-expiry-hint"
                  >
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {currentExpiryMs != null ? (
                      <SelectItem value="current">
                        {saved.expired
                          ? t("provider.share.expiryEnded", {
                              date: new Date(currentExpiryMs).toLocaleString(i18n.language),
                            })
                          : t("provider.share.expiryCurrent", {
                              date: new Date(currentExpiryMs).toLocaleString(i18n.language),
                            })}
                      </SelectItem>
                    ) : null}
                    <SelectItem value="permanent">{t("share.expiry.permanent")}</SelectItem>
                    {BUNDLE_SHARE_EXPIRY_PRESETS.map((preset) => (
                      <SelectItem key={preset.value} value={preset.value}>
                        {t("provider.share.expiryFromNow", { duration: t(preset.labelKey) })}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p id="bundle-share-expiry-hint" className="text-xs text-muted-foreground">
                  {t("provider.share.expiryHint")}
                </p>
              </div>
            </div>
          </div>
          <div className="border-t border-border-default/70 pt-4 md:col-span-2">
            {grokMedia && (!draft.baseline || draft.baseline.grantCapabilityPolicy) && (
              <p className="mb-2 text-xs text-muted-foreground">{t("share.grantMedia.byUserHint")}</p>
            )}
            <ShareUserGrantsEditor
              initialEmail={initialEmail}
              grantCapabilities={draft.baseline?.grantCapabilityPolicy}
              shareTokenLimit={Number(draft.tokenLimit) || -1}
              shareParallelLimit={positiveShareLimit(draft.parallelLimit)}
              shareId={draft.baseline?.shareId}
              configRevision={draft.baseline?.configRevision}
              disabled={disabled}
              freeAccess={draft.freeAccess}
              ownerOnly={draft.ownerOnly}
              value={displayedUserGrants}
              ownerEmail={normalizedOwnerEmail}
              defaultPolicy={defaultUserPolicy}
              protectedEmails={routerManagedEmails}
              usageEdits={draft.userUsageEdits}
              savedGrants={draft.baseline?.userGrants ?? {}}
              invitationFor={invitationFor}
              valueUsageInitializations={draft.userValueUsageInitializations}
              onValueUsageInitializationsChange={updateValueUsageInitializations}
              onUsageEditsChange={updateUserUsageEdits}
              onChange={updateUserGrants}
            />
          </div>
        </div>
      ) : (
        <p className="text-sm text-muted-foreground">{t("providerEdit.shareHint")}</p>
      )}
    </ConfigCard>
  );
});
