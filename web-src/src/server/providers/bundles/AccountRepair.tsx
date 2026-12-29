import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { DevinOAuthSection } from "@/components/providers/forms/DevinOAuthSection";
import { DeviceCodeManagedAccountSection } from "@/components/providers/forms/KimiOAuthSection";
import { KiroOrganizationLogin } from "@/components/providers/forms/KiroOrganizationLogin";
import { refreshAccountViews } from "@/components/providers/forms/hooks/useManagedAuth";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { buddyReauthorizationOptions, managedAuthAccountLabel } from "@/lib/authBinding";
import { requiresProviderReauthorization } from "@/lib/providerErrors";
import { useWorkspaceCommand } from "@/lib/workspaceScope";

function repairOptions(account: ManagedAuthAccount) {
  if (account.canReauthorize === false) return null;
  const identity = { accountId: account.id, authIdentityGeneration: account.authIdentityGeneration };
  switch (account.provider) {
    case "codebuddy_oauth":
    case "workbuddy_oauth":
      return buddyReauthorizationOptions(account);
    case "qoder_cosy":
      return account.qoder && account.qoder.credentialRail !== "pat_job_token"
        ? { ...identity, qoderSite: account.qoder.site } : null;
    case "kiro_oauth":
      return { ...identity, kiroLoginProvider: account.kiroLoginProvider };
    case "muse_web":
    case "google_gemini_oauth":
    case "cursor_oauth":
      return null;
    default:
      return identity;
  }
}

export function AccountRepair({ bound, catalogError }: {
  bound: ManagedAuthAccount;
  catalogError?: unknown;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const canLogin = useWorkspaceCommand("auth_start_login");
  if (!bound.requiresReauthorization && !requiresProviderReauthorization(catalogError)) return null;
  const options = repairOptions(bound);
  const product = bound.provider;
  const callback = product === "claude_oauth" ? { label: t("claudeOauth.pasteCodeLabel") }
    : product === "grok_oauth" ? { label: t("grokOauth.callbackRequired") }
    : product.startsWith("trae_") ? { label: t("traeOauth.callbackUrl"), hint: t("traeOauth.callbackHint") }
    : null;
  return (
    <section id="bundle-card-repair" tabIndex={-1}
      className="space-y-2 rounded-lg border border-amber-500/50 bg-amber-500/5 p-4 text-sm">
      <h3 className="font-semibold">{t("accountRepair.stopped")}</h3>
      <p className="break-all font-medium">{managedAuthAccountLabel(bound)}</p>
      {bound.reauthorizationSinceMs && <p className="text-xs text-muted-foreground">
        {t(bound.reauthorizationReason === "invalid_grant" ? "buddyAuth.revokedAt" : "buddyAuth.failedAt",
          { time: new Date(bound.reauthorizationSinceMs).toLocaleString() })}
      </p>}
      {canLogin && (!options ? (
        <>
          <p>{t("accountRepair.credentials")}</p>
          <a className="underline" href="#bundle-card-connection">{t("accountRepair.connection")}</a>
        </>
      ) : (
        <>
          <p>{t("accountRepair.hint")}</p>
          {product === "amazon_q_oauth" && <p className="font-medium">{t("accountRepair.amazon")}</p>}
          {product === "kiro_oauth" && bound.kiroOrganization ? (
            <KiroOrganizationLogin selected={bound} disabled={false} repair
              onComplete={async () => { await refreshAccountViews(client, product); }} />
          ) : product === "devin_oauth" ? (
            <DevinOAuthSection repair={bound} />
          ) : (
            <DeviceCodeManagedAccountSection
              authProvider={product}
              authStatusLabel={t("accountRepair.stopped")}
              loginLabel={t("accountRepair.login")}
              reauthorizationOnly
              repair={bound}
              loginOptions={options}
              manualCallback={callback ? { ...callback, submitLabel: t("grokOauth.finishLogin") } : undefined}
            />
          )}
        </>
      ))}
    </section>
  );
}
