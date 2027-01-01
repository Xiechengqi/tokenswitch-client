import { AccountUsageHint, useAccountUsageLabel } from "./AccountUsage";
import { useAccountRemoval } from "./useAccountRemoval";
import { AccountLoginExpired, ManagedAccountBadge } from "./ManagedAccountBadge";
import { useContext, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { invokeCommand } from "@/lib/runtime";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { useManagedAuth } from "./hooks/useManagedAuth";
import { DeviceCodeManagedAccountSection } from "./KimiOAuthSection";

interface Props {
  provider: "muse_oauth" | "muse_web";
  selectedAccountId?: string | null;
  onAccountSelect?: (id: string | null) => void;
  showLoggedInAccounts?: boolean;
}

function quotaSummary(account: ManagedAuthAccount, t: ReturnType<typeof useTranslation>["t"]) {
  const quota = account.museQuota;
  if (!quota) return "";
  const extra = quota.extra;
  return [
    ...((quota.tiers || []).map(tier => [
      t(tier.name === "weekly" ? "muse.weekly" : "muse.window"),
      tier.stale ? t("muse.stale") : tier.utilization != null ? tier.utilization + "%" : "—",
      tier.windowDurationMins && t("muse.duration", { count: tier.windowDurationMins }),
      tier.observedAtMs && t("muse.observed") + " " + new Date(tier.observedAtMs).toLocaleString(),
      tier.resetsAt && t("muse.resets") + " " + new Date(tier.resetsAt).toLocaleString(),
    ].filter(Boolean).join(" "))),
    extra?.resetText,
    extra?.extraUsedPercent != null && t("muse.extra") + " " + extra.extraUsedPercent + "%",
    extra?.balance && t("muse.balance") + " " + extra.balance,
    !quota.tiers?.some(tier => tier.observedAtMs) && quota.observedAtMs && t("muse.observed") + " " + new Date(quota.observedAtMs).toLocaleString(),
  ].filter(Boolean).join(" · ");
}

function RecheckSubscription({ account }: { account: ManagedAuthAccount }) {
  const { t } = useTranslation();
  const { refetchStatus } = useManagedAuth("muse_oauth");
  const [busy, setBusy] = useState(false);
  if (!account.museCredentials?.canReissue ||
      (account.entitlementStatus !== "subscription_required" && account.entitlementStatus !== "issuance_denied" && account.museCredentials.canInfer)) return null;
  async function recheck() {
    setBusy(true);
    try {
      await invokeCommand("muse_recheck_subscription", {
        accountId: account.id,
        authIdentityGeneration: account.authIdentityGeneration,
      });
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      await refetchStatus();
      setBusy(false);
    }
  }
  return <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => void recheck()}>
    {t("muse.recheck")}
  </Button>;
}

export function MuseAccountSection({ provider, ...props }: Props) {
  const { t } = useTranslation();
  if (provider === "muse_web") return <MuseWebSection {...props} />;

  return (
    <DeviceCodeManagedAccountSection
      {...props}
      authProvider={provider}
      allowDefaultAccountOption={false}
      authStatusLabel={t("muse.code")}
      loginLabel={t("muse.login")}
      renderAccountDetails={(account) => <RecheckSubscription account={account} />}
      renderAccountMetadata={(account) => [
        account.subscriptionLevel,
        account.museCredentials && t(account.museCredentials.keyRejected ? "muse.keyRejected" : account.museCredentials.canInfer ? "muse.keyReady" : "muse.noKey"),
        account.museCredentials?.deviceRevoked && t("muse.deviceRevoked"),
        account.museCredentials && t(account.museCredentials.canReissue ? "muse.renewable" : "muse.reauthorize"),
        account.museCredentials?.expiresAtMs && t("muse.expiry") + " " + new Date(account.museCredentials.expiresAtMs).toLocaleString(),
        account.museCredentials?.issuanceFailed && t("muse.mintFailed"),
        quotaSummary(account, t),
        account.entitlementStatus && t("muse." + account.entitlementStatus, {
          defaultValue: account.entitlementStatus,
        }),
      ].filter(Boolean).join(" · ")}
    />
  );
}

function MuseWebSection({ selectedAccountId, onAccountSelect }: Omit<Props, "provider">) {
  const usageLabel = useAccountUsageLabel();
  const { t } = useTranslation();
  const { accounts, refetchStatus, removeAccountAsync, invalidateAccountViews } = useManagedAuth("muse_web");
  const expired = useContext(AccountLoginExpired);
  const [cookie, setCookie] = useState("");
  const [busy, setBusy] = useState(false);
  const [localId, setLocalId] = useState(selectedAccountId ?? "");
  const id = onAccountSelect ? (selectedAccountId ?? "") : localId;

  function choose(value: string) {
    setLocalId(value);
    onAccountSelect?.(value || null);
  }

  async function perform(operation: () => Promise<void>) {
    setBusy(true);
    try {
      await operation();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }

  async function importSession() {
    const account = await invokeCommand<ManagedAuthAccount>("muse_import_session", { cookie: cookie.trim() });
    setCookie("");
    await invalidateAccountViews();
    choose(account.id);
  }

  async function readQuota() {
    const result = await invokeCommand<{ weeklyUsedPercent: number | null; plan: string | null }>(
      "muse_web_quota", { accountId: id },
    );
    await refetchStatus();
    const usage = result.weeklyUsedPercent == null ? t("muse.quotaUnknown") : result.weeklyUsedPercent + "%";
    toast.info([result.plan, usage].filter(Boolean).join(" · "));
  }

  const removal = useAccountRemoval({
    accounts, removeAccountAsync, selectedAccountId: id, onAccountSelect: () => choose(""),
  });

  return (
    <div className="space-y-2">
      {removal.dialog}
      <ManagedAccountBadge />
      <select className="w-full rounded border p-2" aria-label={t("muse.web")} value={id}
        onChange={(event) => choose(event.target.value)}>
        <option value="">{t("muse.web")}</option>
        {accounts.map(account => <option key={account.id} value={account.id}>{account.email || account.id}{usageLabel(account.id)}</option>)}
      </select>
      <AccountUsageHint id={id} />
      {accounts.filter(a => a.id === id).map(a => (
        <div key={a.id} className="text-sm">
          <p>{[a.subscriptionLevel, quotaSummary(a, t)].filter(Boolean).join(" · ")}</p>
          {a.museHealth && <p>{(["authentication", "workspace", "page"] as const)
            .map(key => t("muse." + key) + " " + t("muse.health." + a.museHealth?.[key], { defaultValue: "—" }))
            .join(" · ")}</p>}
        </div>
      ))}
      <Input type="password" autoComplete="off" aria-label={t("muse.web")} placeholder="hatch_sess=…"
        value={cookie} onChange={(event) => setCookie(event.target.value)} />
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant={expired ? "outline" : "default"} disabled={busy || !cookie.trim()} onClick={() => void perform(importSession)}>
          {t("muse.import")}
        </Button>
        {id && <>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void perform(readQuota)}>
            {t("muse.quota")}
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={event => removal.confirm(event, id)}>
            {t("accountAuth.removeAccount")}
          </Button>
        </>}
      </div>
    </div>
  );
}
