import { useState } from "react";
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
      renderAccountMetadata={(account) => [
        account.subscriptionLevel,
        account.entitlementStatus && t("muse." + account.entitlementStatus, {
          defaultValue: account.entitlementStatus,
        }),
      ].filter(Boolean).join(" · ")}
    />
  );
}

function MuseWebSection({ selectedAccountId, onAccountSelect }: Omit<Props, "provider">) {
  const { t } = useTranslation();
  const { accounts, refetchStatus, removeAccountAsync } = useManagedAuth("muse_web");
  const [cookie, setCookie] = useState("");
  const [busy, setBusy] = useState(false);
  const [localId, setLocalId] = useState("");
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
    await refetchStatus();
    choose(account.id);
  }

  async function readQuota() {
    const result = await invokeCommand<{ weeklyUsedPercent: number | null; plan: string | null }>(
      "muse_web_quota", { accountId: id },
    );
    const usage = result.weeklyUsedPercent == null ? t("muse.quotaUnknown") : result.weeklyUsedPercent + "%";
    toast.info([result.plan, usage].filter(Boolean).join(" · "));
  }

  async function remove() {
    await removeAccountAsync(id);
    choose("");
  }

  return (
    <div className="space-y-2">
      <select className="w-full rounded border p-2" aria-label={t("muse.web")} value={id}
        onChange={(event) => choose(event.target.value)}>
        <option value="">{t("muse.web")}</option>
        {accounts.map(account => <option key={account.id} value={account.id}>{account.email || account.id}</option>)}
      </select>
      <Input type="password" autoComplete="off" aria-label={t("muse.web")} placeholder="hatch_sess=…"
        value={cookie} onChange={(event) => setCookie(event.target.value)} />
      <div className="flex flex-wrap gap-2">
        <Button type="button" disabled={busy || !cookie.trim()} onClick={() => void perform(importSession)}>
          {t("muse.import")}
        </Button>
        {id && <>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void perform(readQuota)}>
            {t("muse.quota")}
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void perform(remove)}>
            {t("common.delete")}
          </Button>
        </>}
      </div>
    </div>
  );
}
