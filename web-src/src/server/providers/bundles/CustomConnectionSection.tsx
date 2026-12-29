import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, ChevronRight } from "lucide-react";

import { useProviderDisclosures } from "@/components/providers/providerDisclosures";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { ProviderBundleView } from "@/lib/api/providers";
import { cn } from "@/lib/utils";
import { APP_LABELS, AppLogo } from "./bundleApps";
import { BundleCredentialField } from "./BundleCredentialField";
import { effectiveSurfacePolicy, PRIMARY_SECRET_SLOT, type BundleSurfaceEditorDraft } from "./bundleDraft";
import { fieldErrorClass, protocolLabel } from "./bundleFields";
import { bundleValidationFieldId } from "./bundleValidation";
import { CheckLine } from "./ConnectionCheck";
import {
  interfaceConflict,
  requestUrlPreview,
  setInterfaceEnabled,
  setInterfaceFollows,
  sharedCarrier,
  unifyInterfaces,
  updateInterface,
  updateSharedConnection,
} from "./customConnection";
import { policySummary } from "./modelPolicySummary";
import { StatusDot, type ReadinessTone } from "./StatusDot";
import { SurfaceEditor } from "./SurfaceEditor";
import type { DraftCheckControl } from "./useDraftCheck";
import type { useProviderDraft } from "./useProviderDraft";
import type { useProviderValidation } from "./useProviderValidation";

/** One address, one Key, and the interfaces to offer with them. */
export function CustomConnectionSection({
  state,
  savedBundle,
  validationState,
  check,
  checkButton,
  checkResults,
  surfaceTone,
}: {
  state: ReturnType<typeof useProviderDraft>;
  savedBundle?: ProviderBundleView;
  validationState: ReturnType<typeof useProviderValidation>;
  check: DraftCheckControl;
  checkButton: ReactNode;
  checkResults: ReactNode;
  surfaceTone: (surface: BundleSurfaceEditorDraft) => ReadinessTone;
}) {
  const { t } = useTranslation();
  const disclosures = useProviderDisclosures();
  const { draft, updateDraft } = state;
  const { validation, validationMessage } = validationState;
  const shared = draft.shared;
  if (!shared) return null;
  const errorFor = (field: string) =>
    validation && !validation.surface && validation.field === field
      ? validationMessage(validation)
      : undefined;
  const endpointError = errorFor("endpoint");
  const interfacesError = errorFor("surfaces");
  // A stored Key cannot be copied to an interface that never had one.
  const reenter = draft.surfaces.some(
    (surface) => surface.follows && surface.enabled && !surface.secret.configured && !surface.secret.value,
  );
  const keySource =
    savedBundle &&
    draft.surfaces.find(
      (surface) =>
        surface.follows && savedBundle.surfaces[surface.app]?.credentialSlots.includes(PRIMARY_SECRET_SLOT),
    );
  const carrier = sharedCarrier(draft);
  const conflict = interfaceConflict(draft);
  const openInterface = disclosures.values.interfaceApp;

  return (
    <div className="space-y-6">
      <div className="space-y-4">
        <div className="space-y-1.5">
          <Label htmlFor="bundle-field-endpoint">{t("serverProviderForm.endpoint.url")}</Label>
          <Input
            id="bundle-field-endpoint"
            type="url"
            inputMode="url"
            autoComplete="off"
            spellCheck={false}
            placeholder="https://api.example.com/v1"
            aria-invalid={!!endpointError}
            aria-describedby={endpointError ? "bundle-field-endpoint-error" : "bundle-field-endpoint-hint"}
            className={fieldErrorClass(!!endpointError)}
            value={shared.endpoint}
            onChange={(event) => updateDraft(updateSharedConnection(draft, { endpoint: event.target.value }))}
          />
          {endpointError ? (
            <p id="bundle-field-endpoint-error" className="text-xs text-destructive">
              {endpointError}
            </p>
          ) : (
            <p id="bundle-field-endpoint-hint" className="text-xs text-muted-foreground">
              {t("providerSetup.addressHint")}
            </p>
          )}
        </div>
        <BundleCredentialField
          key={[draft.id, draft.expectedRevision].join(":")}
          fieldId={bundleValidationFieldId({ field: "surfaceSecret" })}
          app={keySource?.app}
          bundleId={(keySource && savedBundle?.surfaces[keySource.app]?.provider.id) ?? ""}
          slot={PRIMARY_SECRET_SLOT}
          label={t("providerBundle.apiKey")}
          optional={false}
          secret={{ ...shared.secret, configured: shared.secret.configured && !reenter }}
          error={errorFor("surfaceSecret")}
          action={checkButton}
          hint={
            carrier && (
              <p className="text-xs text-muted-foreground">{t("providerSetup.carrier", { carrier })}</p>
            )
          }
          onChange={({ value }) =>
            updateDraft(updateSharedConnection(draft, { secret: { ...shared.secret, value, clear: false } }))
          }
        />
        {checkResults}
      </div>

      <fieldset className="min-w-0 space-y-2">
        <legend className="text-sm font-medium">{t("providerSetup.interfaces")}</legend>
        <p className="text-xs text-muted-foreground">{t("providerSetup.interfacesHint")}</p>
        {interfacesError && (
          <p id="bundle-field-surfaces" tabIndex={-1} className="text-xs text-destructive">
            {interfacesError}
          </p>
        )}
        <div className="space-y-2">
          {draft.surfaces.map((surface) => {
            const { app } = surface;
            const open = openInterface === app;
            const url = requestUrlPreview(surface.endpoint, surface.customBinding?.upstreamProtocol);
            const result =
              surface.enabled && !check.state?.running
                ? check.state?.results.find((item) => item.app === app)
                : undefined;
            const conflictMessage =
              validation?.code === "shareCredentialConflict" && validation.surface === app
                ? validationMessage(validation)
                : undefined;
            return (
              <div
                key={app}
                className={cn("min-w-0 rounded-md border", conflictMessage && "border-destructive")}
              >
                <div className="flex min-w-0 items-center gap-3 px-3 py-2.5">
                  <Switch
                    id={"surface-" + app + "-enabled"}
                    aria-label={APP_LABELS[app] + " API"}
                    checked={surface.enabled}
                    onCheckedChange={(enabled) => updateDraft(setInterfaceEnabled(draft, app, enabled))}
                  />
                  <button
                    id={"bundle-interface-" + app}
                    type="button"
                    aria-label={APP_LABELS[app] + " API"}
                    aria-expanded={open}
                    aria-controls={"bundle-interface-panel-" + app}
                    className="flex min-w-0 flex-1 items-center gap-2 rounded text-left focus-visible:outline focus-visible:outline-2 focus-visible:outline-ring"
                    onClick={() => disclosures.remember({ interfaceApp: open ? null : app })}
                  >
                    <AppLogo app={app} size={16} muted={!surface.enabled} />
                    <span className="min-w-0 flex-1">
                      <span className="flex flex-wrap items-center gap-x-2">
                        <span
                          className={cn("text-sm font-medium", !surface.enabled && "text-muted-foreground")}
                        >
                          {APP_LABELS[app]} API
                        </span>
                        <StatusDot tone={surfaceTone(surface)} />
                        <span className="text-xs text-muted-foreground">
                          {[
                            surface.customBinding && protocolLabel(surface.customBinding.upstreamProtocol),
                            surface.enabled && policySummary(effectiveSurfacePolicy(draft, surface), t),
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                        {surface.enabled && !surface.follows && (
                          <span className="text-xs text-muted-foreground">
                            {t("providerSetup.ownConnection")}
                          </span>
                        )}
                      </span>
                      {surface.enabled && url && (
                        <span
                          className="block truncate font-mono text-[11px] text-muted-foreground"
                          title={url}
                        >
                          {url}
                        </span>
                      )}
                    </span>
                    <ChevronRight
                      aria-hidden
                      className={cn(
                        "h-4 w-4 shrink-0 text-muted-foreground transition-transform",
                        open && "rotate-90",
                      )}
                    />
                  </button>
                </div>
                {conflictMessage && (
                  <p className="px-3 pb-2.5 text-xs text-destructive [overflow-wrap:anywhere]">
                    {conflictMessage}
                  </p>
                )}
                {result && check.state && check.state.results.length > 1 && (
                  <div className="px-3 pb-2.5">
                    <CheckLine check={check} result={result} probe={check.state.probe} />
                  </div>
                )}
                {open && (
                  <div id={"bundle-interface-panel-" + app} className="border-t px-3 pb-4">
                    <SurfaceEditor
                      saved={savedBundle}
                      error={validation ? validationMessage(validation) : undefined}
                      surface={surface}
                      validation={validation}
                      onChange={(next) => updateDraft(updateInterface(draft, next))}
                      onFollowsChange={(follows) => updateDraft(setInterfaceFollows(draft, app, follows))}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
        {conflict && (
          <div
            id="bundle-interface-conflict"
            role="status"
            className="flex flex-wrap items-center gap-3 rounded-md border border-warning/30 bg-warning/10 px-3 py-2.5 text-xs"
          >
            <AlertTriangle aria-hidden className="h-4 w-4 shrink-0 text-warning" />
            <span className="min-w-0 flex-1 basis-56 [overflow-wrap:anywhere]">
              {t("providerSetup.conflict." + conflict)}
            </span>
            {conflict === "carrier" && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="h-8"
                onClick={() => updateDraft(unifyInterfaces(draft))}
              >
                {t("providerSetup.unify")}
              </Button>
            )}
          </div>
        )}
      </fieldset>
    </div>
  );
}
