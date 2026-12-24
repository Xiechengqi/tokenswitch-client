import { useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Eye, EyeOff, LoaderCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { providersApi } from "@/lib/api/providers";
import { SecretInput } from "@/server/ui/SecretInput";
import { cn } from "@/lib/utils";
import type { CoreProviderApp } from "@/server/providerRegistry";
import type { BundleSecretDraft } from "./bundleDraft";
import { bundleValidationFieldId } from "./bundleValidation";
import { SectionVisible } from "./ConfigCard";

// The revealed secret never enters the editor draft or query cache. Unmount on
// collapse, revision or binding change, and hide when its section is left, so a late response cannot reveal a stale key.
export function BundleCredentialField({
  app,
  fieldId,
  bundleId,
  slot,
  label,
  secret,
  optional,
  error,
  action,
  hint,
  onChange,
}: {
  app?: CoreProviderApp;
  fieldId?: string;
  bundleId: string;
  slot: string;
  label: string;
  secret: BundleSecretDraft;
  optional: boolean;
  error?: string;
  /** Sits beside the input, e.g. a connection check. */
  action?: ReactNode;
  hint?: ReactNode;
  onChange: (value: BundleSecretDraft) => void;
}) {
  const { t } = useTranslation();
  const id = fieldId ?? bundleValidationFieldId({ field: "credential", slot });
  const [revealed, setRevealed] = useState<string>();
  const [status, setStatus] = useState<"idle" | "loading" | "failed">("idle");
  const [editing, setEditing] = useState(false);
  const generation = useRef(0);
  const replacing = !secret.configured || editing || !!secret.value;
  useEffect(
    () => () => {
      generation.current++;
    },
    [],
  );

  const visible = useContext(SectionVisible);
  useEffect(() => {
    if (!visible) hide();
  }, [visible]);

  function hide() {
    generation.current++;
    setStatus("idle");
    setRevealed(undefined);
  }

  async function reveal() {
    if (!app) return;
    const request = ++generation.current;
    setStatus("loading");
    try {
      const value = await providersApi.getCredential(app, bundleId, slot);
      if (request !== generation.current) return;
      setRevealed(value);
      setStatus("idle");
    } catch {
      if (request === generation.current) setStatus("failed");
    }
  }

  return (
    <div className="min-w-0 space-y-1.5">
      <div className={cn("flex flex-wrap items-center justify-between gap-1", secret.configured && "min-h-8")}>
        <Label htmlFor={id}>{label}</Label>
        {secret.configured && (
          <div className="flex flex-wrap gap-1">
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => {
                hide();
                setEditing(!replacing && !secret.clear);
                onChange({ ...secret, clear: false, value: "" });
              }}
            >
              {secret.clear
                ? t("providerEdit.undoClear")
                : replacing
                  ? t("common.cancel")
                  : t("providerEdit.replace")}
            </Button>
            {optional && !secret.clear && !replacing && (
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={() => {
                  hide();
                  onChange({ ...secret, clear: true, value: "" });
                }}
              >
                {t("providerEdit.clear")}
              </Button>
            )}
          </div>
        )}
      </div>
      <div className="flex min-w-0 flex-wrap items-start gap-2">
        <div className="min-w-0 flex-1 basis-56">
          {replacing ? (
            <SecretInput
              id={id}
              autoFocus={editing}
              aria-invalid={!!error}
              aria-describedby={error ? id + "-error" : undefined}
              className={error ? "border-destructive" : "border-input"}
              autoComplete="new-password"
              placeholder={
                secret.configured
                  ? t("providerEdit.emptyKeeps")
                  : t("serverProviderForm.credentials.placeholder")
              }
              value={secret.value}
              onChange={(event) => onChange({ ...secret, value: event.target.value, clear: false })}
            />
          ) : (
            <div className="flex items-center gap-2">
              <Input
                id={id}
                readOnly
                autoComplete="off"
                className="min-w-0 border-input bg-muted/30"
                value={secret.clear ? t("providerEdit.clearing") : (revealed ?? t("providerEdit.configured"))}
              />
              {app && !secret.clear && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  aria-label={
                    t(
                      status === "loading"
                        ? "common.cancel"
                        : revealed !== undefined
                          ? "common.hide"
                          : status === "failed"
                            ? "common.retry"
                            : "common.show",
                    ) +
                    " " +
                    label
                  }
                  onClick={() => {
                    if (revealed !== undefined || status === "loading") hide();
                    else void reveal();
                  }}
                >
                  {status === "loading" ? (
                    <LoaderCircle className="size-4 animate-spin" />
                  ) : revealed !== undefined ? (
                    <EyeOff className="size-4" />
                  ) : (
                    <Eye className="size-4" />
                  )}
                  <span className="ml-1">
                    {status === "loading"
                      ? t("common.cancel")
                      : revealed !== undefined
                        ? t("common.hide")
                        : status === "failed"
                          ? t("common.retry")
                          : t("common.show")}
                  </span>
                </Button>
              )}
            </div>
          )}
        </div>
        {action}
      </div>
      {hint}
      {status === "failed" && (
        <p role="alert" className="text-xs text-destructive">
          {t("serverProviderForm.credentials.loadFailed")}
        </p>
      )}
      {error && (
        <p id={id + "-error"} className="text-xs text-destructive">
          {error}
        </p>
      )}
    </div>
  );
}
