import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { repairError } from "@/lib/authBinding";
import { toast } from "sonner";
import * as authApi from "@/lib/api/auth";
import type { KiroIdcSettings, KiroOrganizationStep, ManagedAuthAccount } from "@/lib/api/auth";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

type Pending = Exclude<KiroOrganizationStep, { stage: "complete" }>;

interface Props {
  disabled: boolean;
  selected?: ManagedAuthAccount;
  repair?: boolean;
  onDevice?: (settings: KiroIdcSettings) => void;
  onComplete: (id: string) => Promise<void>;
}

function cancel(code?: string) {
  if (code) void authApi.authCancelLogin("kiro_oauth", code).catch(() => undefined);
}

export function KiroOrganizationLogin({ disabled, selected, onDevice, onComplete, repair }: Props) {
  const { t } = useTranslation();
  const [settings, setSettings] = useState({ region: "us-east-1", startUrl: "", issuerUrl: "" });
  const [error, setError] = useState("");
  const [pending, setPending] = useState<Pending>();
  const [busy, setBusy] = useState(false);
  const [callback, setCallback] = useState("");
  const active = useRef<string | undefined>(undefined);
  const generation = useRef(0);
  const reset = () => {
    generation.current++;
    cancel(active.current);
    active.current = undefined;
    setPending(undefined);
    setCallback("");
    setBusy(false);
  };

  useEffect(() => () => {
    generation.current++;
    cancel(active.current);
  }, []);

  useEffect(() => {
    if (!pending) return;
    const timer = window.setTimeout(() => {
      reset();
      if (repair) setError(t("accountRepair.expired"));
      else toast.error(t("kiroOauth.expired"));
    }, pending.expires_in * 1000);
    return () => window.clearTimeout(timer);
  }, [pending, repair, t]);

  const submit = async (id?: string) => {
    const current = ++generation.current;
    setBusy(true);
    setError("");
    setCallback("");
    try {
      const step = pending
        ? await authApi.advanceKiroOrganization(pending.device_code, callback.trim())
        : await authApi.startKiroOrganization(id, id ? selected?.authIdentityGeneration : undefined);
      if (current !== generation.current) {
        if (step.stage !== "complete") cancel(step.device_code);
        return;
      }
      if (step.stage === "complete") {
        active.current = undefined;
        setPending(undefined);
        await onComplete(step.accountId);
        toast.success(t("kiroOauth.organizationSuccess"));
      } else {
        active.current = step.device_code;
        setPending(step);
      }
    } catch (error) {
      if (generation.current === current) {
        reset();
        if (repair && selected) setError(repairError(error, selected));
        else toast.error(error instanceof Error ? error.message : String(error));
      }
    } finally {
      if (generation.current === current) setBusy(false);
    }
  };

  const steps = pending ? (
    <div className="mt-3 space-y-3">
      <a className="text-primary underline" href={pending.verification_uri}
        target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
        {pending.stage === "portal" ? t("kiroOauth.openPortal") : t("kiroOauth.openIssuer")}
      </a>
      <p className="text-muted-foreground">{t("kiroOauth.callbackHelp")}</p>
      <Input type="password" autoComplete="off" value={callback} disabled={busy}
        aria-label={t("kiroOauth.callback")} placeholder={t("kiroOauth.callback")}
        onChange={(event) => setCallback(event.target.value)} />
      <div className="flex gap-2">
        <Button type="button" disabled={busy || !callback.trim()} onClick={() => void submit()}>
          {t("kiroOauth.continueLogin")}
        </Button>
        <Button type="button" variant="outline" onClick={() => { reset(); if (repair) setError(t("accountRepair.cancelled")); }}>{t("common.cancel")}</Button>
      </div>
    </div>
  ) : null;
  if (repair && selected) {
    return <>
      {steps ?? <Button type="button" disabled={disabled || busy} onClick={() => void submit(selected.id)}>
        {t("accountRepair.login")}
      </Button>}
      {error && <p role="alert" className="text-sm text-destructive">{error}</p>}
    </>;
  }

  return (
    <details className="rounded-md border px-3 py-2 text-sm">
      <summary className="cursor-pointer font-medium">{t("kiroOauth.organization")}</summary>
      {steps ?? (
        <div className="mt-3 space-y-3">
          <p className="text-muted-foreground">{t("kiroOauth.organizationHelp")}</p>
          <div className="flex flex-wrap gap-2">
            <Button type="button" variant="outline" disabled={disabled || busy} onClick={() => void submit()}>
              {t("kiroOauth.newOrganization")}
            </Button>
            {selected && (
              <Button type="button" variant="outline" disabled={disabled || busy} onClick={() => void submit(selected.id)}>
                {t("kiroOauth.reauthorize", { account: selected.email || selected.login })}
              </Button>
            )}
          </div>
          <details>
            <summary className="cursor-pointer">{t("kiroOauth.idc")}</summary>
            {(["region", "startUrl", "issuerUrl"] as const).map((key) => (
              <Label className="mt-3 block space-y-1" key={key}>
                <span>{t("kiroOauth." + key)}</span>
                <Input value={settings[key]} autoComplete="off"
                  onChange={(event) => setSettings({ ...settings, [key]: event.target.value.trim() })} />
              </Label>
            ))}
            <Button type="button" className="mt-3" variant="outline"
              disabled={busy || disabled || !settings.region || !settings.startUrl.startsWith("https://") || !settings.issuerUrl.startsWith("https://")}
              onClick={() => onDevice?.(settings)}>{t("kiroOauth.idcLogin")}</Button>
          </details>
        </div>
      )}
    </details>
  );
}
