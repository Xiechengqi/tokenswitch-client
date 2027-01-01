import { createContext, useContext, useRef, useState, type MouseEvent } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView } from "@/lib/api/providers";
import { managedAuthAccountLabel } from "@/lib/authBinding";
import { useProviderBundlesQuery } from "@/lib/query/providerBundles";
import { servicesUsingAccounts } from "@/server/providers/bundles/bundleCard";
import { logoutAccountsAndClearSelection, removeAccountAndUpdateSelection } from "./accountSelectionActions";

export type EditAccountService = (bundle: ProviderBundleView, repair?: ManagedAuthAccount | "model" | { email: string; operation: import("@/lib/share-capabilities").ShareOperation }) => void;
export const OpenAccountService = createContext<EditAccountService>(() => {});

interface RemovalOptions {
  accounts: ManagedAuthAccount[];
  removeAccountAsync: (id: string) => Promise<unknown>;
  logoutAsync?: () => Promise<unknown>;
  selectedAccountId?: string | null;
  activeAccountId?: string | null;
  onAccountSelect?: (id: string | null) => void;
  beforeRemove?: () => void;
}

export function useAccountRemoval(options: RemovalOptions) {
  const [request, setRequest] = useState<{ trigger: HTMLElement; id?: string }>();
  const targets = request?.id === undefined ? options.accounts :
    options.accounts.filter(account => account.id === request.id);

  function confirm(event: MouseEvent<HTMLElement>, id?: string) {
    if (id === undefined && !options.logoutAsync) return;
    event.preventDefault();
    event.stopPropagation();
    setRequest({ trigger: event.currentTarget, id });
  }

  async function remove() {
    options.beforeRemove?.();
    if (request?.id !== undefined) {
      await removeAccountAndUpdateSelection({
        accountId: request.id,
        selectedAccountId: request.id === options.activeAccountId ? request.id : options.selectedAccountId,
        removeAccount: options.removeAccountAsync,
        onAccountSelect: options.onAccountSelect,
      });
    } else if (options.logoutAsync) {
      await logoutAccountsAndClearSelection({ logout: options.logoutAsync, onAccountSelect: options.onAccountSelect });
    }
  }

  return {
    confirm,
    dialog: request && targets.length > 0 && (
      <RemovalDialog accounts={targets} all={request.id === undefined} trigger={request.trigger}
        remove={remove} close={() => setRequest(undefined)} />
    ),
  };
}

function RemovalDialog({ accounts, all, trigger, remove, close }: {
  accounts: ManagedAuthAccount[];
  all: boolean;
  trigger: HTMLElement;
  remove: () => Promise<void>;
  close: () => void;
}) {
  const { t } = useTranslation();
  const query = useProviderBundlesQuery();
  const openService = useContext(OpenAccountService);
  const services = query.isSuccess ? servicesUsingAccounts(query.data, accounts) : [];
  const [failure, setFailure] = useState<"inUse" | "failed">();
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const blocked = services.length > 0 || failure === "inUse";
  const fallback = useRef(trigger.closest("[data-account-product]")?.querySelector("button"));

  async function submit() {
    if (submitting.current || blocked || !query.isSuccess) return;
    submitting.current = true;
    setBusy(true);
    setFailure(undefined);
    try {
      await remove();
      close();
      toast.success(t("accounts.removed"));
    } catch (error) {
      const inUse = (error as { code?: string } | null)?.code === "tokenswitch_account_in_use";
      setFailure(inUse ? "inUse" : "failed");
      if (inUse) void query.refetch();
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  }

  return (
    <Dialog open onOpenChange={open => { if (!open && !submitting.current) close(); }}>
      <DialogContent zIndex="alert" className="w-[calc(100%-2rem)] gap-4 overflow-y-auto rounded-xl p-5 [overflow-wrap:anywhere]"
        onCloseAutoFocus={event => {
          event.preventDefault();
          (trigger.isConnected ? trigger : fallback.current)?.focus();
        }}>
        <DialogTitle>{all ? t("accounts.removeAll", { count: accounts.length }) : t("accountAuth.removeAccount")}</DialogTitle>
        <ul className="list-inside list-disc text-sm">
          {accounts.map(account => <li key={account.id}>{managedAuthAccountLabel(account)}</li>)}
        </ul>
        <DialogDescription role={failure ? "alert" : undefined}>
          {blocked ? t("accounts.inUse") : query.isError ? t("accounts.unknown") :
            !query.isSuccess ? t("accounts.loading") : t("accounts.consequence")}
        </DialogDescription>
        {failure === "failed" && <p role="alert" className="text-sm text-destructive">{t("accounts.failed")}</p>}
        {services.map(bundle => (
          <div key={bundle.id} className="flex items-center justify-between gap-2 text-sm">
            <span>{bundle.name}</span>
            <Button type="button" size="sm" variant="outline" disabled={busy}
              onClick={() => { close(); openService(bundle); }}>{t("accounts.open")}</Button>
          </div>
        ))}
        <div className="flex flex-wrap justify-end gap-2">
          <Button type="button" variant="outline" disabled={busy} onClick={close}>{t("common.cancel")}</Button>
          {query.isError && <Button type="button" disabled={busy} onClick={() => void query.refetch()}>{t("common.retry")}</Button>}
          {query.isSuccess && !blocked && (
            <Button type="button" variant="destructive" disabled={busy} onClick={() => void submit()}>
              {t("accounts.remove")}
            </Button>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}
