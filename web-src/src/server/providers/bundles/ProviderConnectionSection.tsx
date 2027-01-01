import { useIsTenant } from "@/lib/workspaceScope";
import { fieldErrorClass } from "./bundleFields";
import { useTranslation } from "react-i18next";
import { KeyRound } from "lucide-react";
import { useBundleModelCatalogs } from "./useBundleModelCatalogs";

import { ManagedAccountSection } from "@/components/providers/forms/ManagedAccountSection";
import { Button } from "@/components/ui/button";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import type { ProviderBundleView, ProviderDraftProbe } from "@/lib/api/providers";
import { profileById, type ProviderFamilySpec } from "@/server/providerRegistry";
import { profileAllowsEndpointEditing } from "@/server/providers/editor/providerDraft";
import { useProviderValidation } from "./useProviderValidation";
import { useProviderDraft } from "./useProviderDraft";
import { BundleCredentialField } from "./BundleCredentialField";
import { cn } from "@/lib/utils";
import {
  familyCredentialSlots,
  usageCredentialSlots,
  type BundleSurfaceEditorDraft,
} from "./bundleDraft";
import { bundleValidationFieldId, matchesBundleValidationIssue } from "./bundleValidation";
import { ConfigCard } from "./ConfigCard";
import { CheckButton, CheckResults } from "./ConnectionCheck";
import { CustomConnectionSection } from "./CustomConnectionSection";
import { StatusDot, useGapLabel, type ReadinessTone } from "./StatusDot";
import type { DraftCheckControl } from "./useDraftCheck";
import { type BundleGap } from "./bundleReadiness";
import { familyIsExperimental } from "./familyCatalog";
import { PLAN_KEY_GUIDES, USAGE_KEY_SAFETY_URL, wrongPlanKeyPrefix } from "./planKeyGuide";

const PRIMARY_KEY_LABEL = "API Key / Token";

function fieldLabel(logical: string): string {
  if (logical.endsWith("/VOLC_ACCESS_KEY_ID")) {
    return "Access Key ID";
  }
  if (logical.endsWith("/VOLC_SECRET_ACCESS_KEY")) {
    return "Secret Access Key";
  }
  switch (logical) {
    case "access_key_id":
      return "AWS Access Key ID";
    case "secret_access_key":
      return "AWS Secret Access Key";
    case "session_token":
      return "AWS Session Token";
    default:
      return PRIMARY_KEY_LABEL;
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
  duplicateName,
  onNameChange,
  family,
  persisted,
  accounts,
  validationState,
  savedBundle,
  check,
  onCheck,
  onOpenModels,
  accountCheck,
  onCheckAccount,
  surfaceTone,
  gap,
}: {
  state: ReturnType<typeof useProviderDraft>;
  duplicateName: boolean;
  onNameChange: (name: string) => void;
  family: ProviderFamilySpec;
  persisted: boolean;
  accounts: ReturnType<typeof useBundleModelCatalogs>["accounts"];
  validationState: ReturnType<typeof useProviderValidation>;
  savedBundle?: ProviderBundleView;
  check: DraftCheckControl;
  onCheck: (probe: ProviderDraftProbe) => void;
  onOpenModels: () => void;
  accountCheck?: ReturnType<ReturnType<typeof useBundleModelCatalogs>["accountCheck"]>;
  onCheckAccount: () => void;
  surfaceTone: (surface: BundleSurfaceEditorDraft) => ReadinessTone;
  gap: BundleGap | null;
}) {
  const { t } = useTranslation();
  const tenant = useIsTenant();
  const { draft, setDraft } = state;
  const { validation, validationMessage } = validationState;
  const credentialProfile = profileById(family.credentialProfileId);
  const credentialSourceApp = credentialProfile?.app;
  const commonEndpointEditable =
    family.endpointScope === "bundle" &&
    family.surfaces.some((surface) => {
      const profile = profileById(surface.profileId);
      return profile ? profileAllowsEndpointEditing(profile) : false;
    });
  const selected = accounts.find(account => account.id === draft.accountId);
  const managed = credentialProfile?.credentialPolicy.mode === "managed_account";
  const custom = family.endpointScope === "surface";
  const slots = familyCredentialSlots(family);
  const usageSlots = usageCredentialSlots(family);
  const singleKey =
    slots.length - usageSlots.length === 1 && credentialProfile?.formComposition !== "aws";
  const guide = PLAN_KEY_GUIDES[family.familyId];
  const checkButton = (
    <CheckButton
      running={check.state?.running === true}
      disabled={!draft.surfaces.some((surface) => surface.enabled)}
      onClick={() => onCheck("models")}
    />
  );
  const checkResults = (
    <CheckResults
      check={check}
      perInterface={custom}
      onRequest={() => onCheck("request")}
      onOpenModels={onOpenModels}
    />
  );

  const credentialField = ({ logical, pointer }: (typeof slots)[number]) => {
    const actualPointer =
      Object.keys(draft.secrets).find(
        (slot) => slot === pointer || slot.endsWith(pointer.slice(pointer.lastIndexOf("/"))),
      ) ?? pointer;
    const secret = draft.secrets[actualPointer] ?? {
      configured: false,
      value: "",
      clear: false,
    };
    const label = fieldLabel(logical);
    const keyGuide = label === PRIMARY_KEY_LABEL ? guide : undefined;
    const wrongPrefix = wrongPlanKeyPrefix(keyGuide, secret.value);
    return (
      <BundleCredentialField
        key={[draft.id, draft.expectedRevision, actualPointer].join(":")}
        app={persisted ? credentialSourceApp : undefined}
        bundleId={draft.id}
        slot={actualPointer}
        label={keyGuide ? t("providerGuide.planKey") : label}
        hint={keyGuide ? (
          <div className="space-y-1 text-xs text-muted-foreground">
            <p>
              {t(`providerGuide.key.${keyGuide.id}`)}{" "}
              <a href={keyGuide.url} target="_blank" rel="noopener noreferrer" className="text-primary underline underline-offset-2">
                {t("providerGuide.getKey")}
              </a>
            </p>
            {wrongPrefix && (
              <p role="status" className="text-amber-700 dark:text-amber-300">
                {t("providerGuide.wrongKey", { prefix: wrongPrefix })}
              </p>
            )}
          </div>
        ) : undefined}
        optional={logical === "session_token" || usageSlots.includes(pointer)}
        secret={secret}
        action={singleKey && !usageSlots.includes(pointer) ? checkButton : undefined}
        error={validation?.slot === actualPointer ? validationMessage(validation) : undefined}
        onChange={(value) =>
          setDraft((current) => ({
            ...current,
            secrets: { ...current.secrets, [actualPointer]: value },
          }))
        }
      />
    );
  };

  return (
    <ConfigCard
      id="bundle-card-connection"
      title={t("providerBundle.cardConnection", {
        defaultValue: "上游连接",
      })}
      icon={<KeyRound className="h-4 w-4 text-muted-foreground" />}
      status={<CardGapStatus gap={gap} />}
      open
      onOpenChange={() => {}}
    >
      <div className="space-y-5">
        <div className="space-y-1.5">
          <Label htmlFor="bundle-field-name">{t("serverProviderForm.basic.name")}</Label>
          <Input
            id="bundle-field-name"
            value={draft.name}
            maxLength={60}
            aria-describedby="bundle-name-hint"
            aria-invalid={matchesBundleValidationIssue(validation, "name")}
            className={fieldErrorClass(matchesBundleValidationIssue(validation, "name"))}
            onChange={(event) => onNameChange(event.target.value)}
          />
          <div id="bundle-name-hint" className="text-xs text-muted-foreground">
            {!tenant && <p>{custom ? t("providerBundle.publicName") : t("providerBundle.privateName", { brand: family.label })}</p>}
            {duplicateName && <p>{t("providerBundle.sameName")}</p>}
          </div>
          {matchesBundleValidationIssue(validation, "name") && validation && (
            <p className="text-xs text-destructive">{validationMessage(validation)}</p>
          )}
        </div>
        {!persisted && familyIsExperimental(family) && (
          <p className="text-xs text-muted-foreground">{t("providerGuide.experimentalForm")}</p>
        )}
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
            {selected && draft.accountGeneration != null && selected.authIdentityGeneration != null &&
              selected.authIdentityGeneration !== draft.accountGeneration && (
              <div className="mb-3 space-y-2 text-sm">
                <p className="text-destructive">{t("operationError.stale")}</p>
                <Button type="button" data-reselect size="sm" variant="outline"
                  className="h-auto max-w-full whitespace-normal [overflow-wrap:anywhere]"
                  onClick={() => setDraft(current => ({ ...current, accountGeneration: selected.authIdentityGeneration }))}>
                  {t("operationError.reselect", { account: managedAuthAccountLabel(selected) })}
                </Button>
              </div>
            )}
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
            {matchesBundleValidationIssue(validation, "endpoint") && validation && (
              <p className="text-xs text-destructive">{validationMessage(validation)}</p>
            )}
          </div>
        ) : null}

        {slots.length ? (
          <div className={cn("grid gap-4", !singleKey && "md:grid-cols-2")}>
            {slots.filter(({ pointer }) => !usageSlots.includes(pointer)).map(credentialField)}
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
                {matchesBundleValidationIssue(validation, "awsRegion") && validation && (
                  <p className="text-xs text-destructive">{validationMessage(validation)}</p>
                )}
              </div>
            ) : null}
          </div>
        ) : null}

        {custom && (
          <CustomConnectionSection
            state={state}
            savedBundle={savedBundle}
            validationState={validationState}
            check={check}
            checkButton={checkButton}
            checkResults={checkResults}
            surfaceTone={surfaceTone}
          />
        )}
        {!custom && !managed && !singleKey && checkButton}
        {!custom && !managed && checkResults}
        {usageSlots.length > 0 && (
          <fieldset className="min-w-0 rounded-md border border-border p-3">
            <legend className="px-1 text-sm font-medium">{t("providerGuide.usageKey.title")}</legend>
            <div className="space-y-3">
              <div className="space-y-1 text-xs text-muted-foreground">
                <p>{t("providerGuide.usageKey.optional")}</p>
                <p>
                  {t("providerGuide.usageKey.safety")}{" "}
                  <a href={USAGE_KEY_SAFETY_URL} target="_blank" rel="noopener noreferrer" className="whitespace-nowrap text-primary underline underline-offset-2">
                    {t("providerGuide.usageKey.link")}
                  </a>
                </p>
              </div>
              <div className="grid gap-4 md:grid-cols-2">
                {slots.filter(({ pointer }) => usageSlots.includes(pointer)).map(credentialField)}
              </div>
            </div>
          </fieldset>
        )}
        {managed && draft.accountId && accountCheck && (
          <div className="flex flex-wrap items-center gap-3">
            <CheckButton
              running={accountCheck.fetching}
              label={t(accountCheck.message ? "providerSetup.checkAgain" : "providerSetup.checkAccount")}
              onClick={onCheckAccount}
            />
            {!accountCheck.fetching && accountCheck.message && (
              <p
                role="status"
                className={cn(
                  "min-w-0 flex-1 basis-56 text-xs [overflow-wrap:anywhere]",
                  accountCheck.ok ? "text-emerald-700 dark:text-emerald-400" : "text-muted-foreground",
                )}
              >
                {accountCheck.message}
              </p>
            )}
          </div>
        )}
      </div>
    </ConfigCard>
  );
}
