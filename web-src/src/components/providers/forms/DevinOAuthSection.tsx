import { AccountSelect, useAccountUsageLabel } from "./AccountUsage";
import { useAccountRemoval } from "./useAccountRemoval";
import { ManagedAccountBadge } from "./ManagedAccountBadge";
import { useProviderPanel } from "@/components/providers/providerDisclosures";
import { useId, type FormEvent } from "react";
import { useMutation } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import ManagedOauthQuotaFooter from "@/components/ManagedOauthQuotaFooter";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { SelectItem } from "@/components/ui/select";
import { authImportDevinSession, type ManagedAuthAccount } from "@/lib/api/auth";
import { useManagedAuth } from "./hooks/useManagedAuth";

interface DevinOAuthSectionProps {
  repair?: ManagedAuthAccount;
  selectedAccountId?: string | null;
  onAccountSelect?: (id: string, authIdentityGeneration: number) => void;
  showLoggedInAccounts?: boolean;
}

function authorizationLink(value: string): string | undefined {
  try {
    const url = new URL(value);
    if (url.origin === "https://app.devin.ai" && !url.username && !url.password &&
        url.pathname === "/auth/cli/continue" &&
        url.searchParams.get("cli_pkce_marker") === "1" &&
        url.searchParams.get("code_challenge_method") === "S256") {
      return url.href;
    }
  } catch {
    return undefined;
  }
}

export function DevinOAuthSection({
  repair,
  selectedAccountId,
  onAccountSelect,
  showLoggedInAccounts,
}: DevinOAuthSectionProps) {
  const usageLabel = useAccountUsageLabel();
  const { t } = useTranslation();
  const id = useId();
  const auth = useManagedAuth("devin_oauth", undefined, repair);
  const removal = useAccountRemoval({ accounts: auth.accounts, removeAccountAsync: auth.removeAccountAsync });
  const importPanel = useProviderPanel("devin.import");
  const session = repair && !auth.isPolling ? null : auth.deviceCode;
  const link = session && authorizationLink(session.verification_uri);
  const available = auth.accounts.filter((account) => !account.requiresReauthorization);
  const name = (account: ManagedAuthAccount) => account.displayName || account.email || account.login || account.id;
  const select = (account: ManagedAuthAccount) => onAccountSelect?.(account.id, account.authIdentityGeneration);
  const importSession = useMutation({
    mutationFn: authImportDevinSession,
    onSuccess: async (account) => {
      await auth.invalidateAccountViews();
      importPanel.show(false);
      select(account);
    },
  });

  function submitCode(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const input = event.currentTarget.elements.namedItem("code");
    if (!(input instanceof HTMLInputElement) || !input.value.trim()) return;
    const code = input.value.trim();
    input.value = "";
    void auth.submitOauthCallback(code).then((account) => {
      if (account) select(account);
    }).catch(() => {});
  }

  function submitSession(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const input = event.currentTarget.elements.namedItem("sessionToken");
    if (!(input instanceof HTMLInputElement) || !input.value.trim()) return;
    const token = input.value.trim();
    input.value = "";
    importSession.mutate(token);
  }

  return (
    <div className="space-y-3">
      {removal.dialog}
      <ManagedAccountBadge />
      {showLoggedInAccounts && auth.accounts.map((account) => (
        <div key={account.id} className="space-y-2 rounded-md border p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <span className="text-sm font-medium">{name(account)}</span>
              {account.subscriptionLevel && <Badge variant="secondary">{account.subscriptionLevel}</Badge>}
              {account.requiresReauthorization && <Badge variant="outline">{t("devinOauth.reauthorize")}</Badge>}
            </div>
            <div className="flex flex-wrap gap-2">
              {account.requiresReauthorization && (
                <Button size="sm" variant="outline" type="button"
                  disabled={auth.isSubmittingOauthCallback || importSession.isPending}
                  onClick={() => auth.addAccountWithMode("web_paste", { accountId: account.id })}>
                  {t("devinOauth.reauthorize")}
                </Button>
              )}
              <Button size="sm" variant="ghost" type="button" disabled={auth.isRemovingAccount}
                onClick={event => removal.confirm(event, account.id)}>
                {t("accountAuth.removeAccount")}
              </Button>
            </div>
          </div>
          {!account.requiresReauthorization && <ManagedOauthQuotaFooter inline authProvider="devin_oauth" meta={{
            providerType: "devin_oauth",
            authBinding: {
              source: "managed_account",
              authProvider: "devin_oauth",
              accountId: account.id,
              authIdentityGeneration: account.authIdentityGeneration,
            },
          }} />}
        </div>
      ))}
      {onAccountSelect && available.length > 0 && (
        <div className="space-y-2">
          <Label htmlFor={`${id}-account`}>{t("accountAuth.selectAccount")}</Label>
          <AccountSelect
            id={`${id}-account`}
            placeholder={t("accountAuth.selectAccountPlaceholder")}
            value={available.some((account) => account.id === selectedAccountId) ? selectedAccountId ?? "" : ""}
            onValueChange={(accountId) => {
              const account = available.find((entry) => entry.id === accountId);
              if (account) select(account);
            }}
          >
            {available.map((account) => <SelectItem key={account.id} value={account.id}>{name(account)}{usageLabel(account.id)}</SelectItem>)}
          </AccountSelect>
        </div>
      )}

      <div className="flex flex-wrap gap-2">
        <Button type="button" variant={repair ? "default" : "outline"}
          disabled={((!session || !!repair) && auth.isAddingAccount) || auth.isSubmittingOauthCallback || importSession.isPending}
          onClick={() => {
            importPanel.show(false);
            auth.addAccountWithMode("web_paste", { accountId: repair?.id ?? selectedAccountId, authIdentityGeneration: repair?.authIdentityGeneration });
          }}>
          {t(repair ? "accountRepair.login" : session ? "devinOauth.restart" : "devinOauth.start")}
        </Button>
        {!repair && !session && <Button type="button" variant="ghost" disabled={importSession.isPending}
          aria-expanded={importPanel.open} onClick={() => importPanel.setOpen(!importPanel.open)}>{t("devinOauth.import")}</Button>}
      </div>
      {session && !link && <p role="alert" className="text-sm text-destructive">{t("devinOauth.invalidLink")}</p>}
      {session && link && (
        <form key={session.device_code} onSubmit={submitCode} className="space-y-2 rounded-md border p-3">
          <Button asChild variant="link" className="h-auto p-0">
            <a href={link} target="_blank" rel="noopener noreferrer">{t("devinOauth.open")}</a>
          </Button>
          <Label htmlFor={`${id}-code`}>{t("devinOauth.code")}</Label>
          <Input id={`${id}-code`} name="code" type="password" required maxLength={8192} autoComplete="off" spellCheck={false} />
          <div className="flex gap-2">
            <Button size="sm" type="submit" disabled={auth.isSubmittingOauthCallback || !auth.isPolling}>
              {t("devinOauth.complete")}
            </Button>
            <Button size="sm" type="button" variant="outline" onClick={auth.cancelAuth}>{t("common.cancel")}</Button>
          </div>
        </form>
      )}
      {!repair && importPanel.open && !session && (
        <form onSubmit={submitSession} className="space-y-2 rounded-md border p-3">
          <Label htmlFor={`${id}-session`}>{t("devinOauth.session")}</Label>
          <Input id={`${id}-session`} name="sessionToken" type="password" required maxLength={8192}
            autoComplete="off" spellCheck={false} />
          <Button size="sm" type="submit" disabled={importSession.isPending}>{t("devinOauth.import")}</Button>
        </form>
      )}
      {auth.error && <p role="alert" className="text-sm text-destructive">{auth.error}</p>}
      {importSession.isError && <p role="alert" className="text-sm text-destructive">{importSession.error.message}</p>}
    </div>
  );
}
