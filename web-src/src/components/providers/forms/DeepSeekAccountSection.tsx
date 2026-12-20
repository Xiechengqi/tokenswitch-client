import { useProviderPanel } from "@/components/providers/providerDisclosures";
import React from "react";
import { authApi } from "@/lib/api";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Loader2, Plus, User, X } from "lucide-react";
import { removeAccountAndUpdateSelection } from "./accountSelectionActions";
import { useDeepSeekAccount } from "./hooks/useDeepSeekAccount";

interface DeepSeekAccountSectionProps {
  className?: string;
  selectedAccountId?: string | null;
  onAccountSelect?: (accountId: string | null) => void;
  showLoggedInAccounts?: boolean;
}

export const DeepSeekAccountSection: React.FC<DeepSeekAccountSectionProps> = ({
  className,
  selectedAccountId,
  onAccountSelect,
  showLoggedInAccounts = false,
}) => {
  const { t } = useTranslation();
  const [identifier, setIdentifier] = React.useState("");
  const [accessToken, setAccessToken] = React.useState("");
  const [updating, setUpdating] = React.useState<string>();
  const [checking, setChecking] = React.useState<string>();
  const [checks, setChecks] = React.useState<
    Record<string, Awaited<ReturnType<typeof authApi.deepseekAccountVerify>>>
  >({});
  const verify = async (id: string) => {
    setChecking(id);
    setChecks((old) => {
      const next = { ...old };
      delete next[id];
      return next;
    });
    try {
      const result = await authApi.deepseekAccountVerify(id);
      setChecks((old) => ({ ...old, [id]: result }));
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setChecking(undefined);
    }
  };
  const accountForm = useProviderPanel("deepseek.accountForm");

  const {
    accounts,
    hasAnyAccount,
    error,
    isAddingAccount,
    isRemovingAccount,
    isSettingDefaultAccount,
    defaultAccountId,
    addAccount,
    removeAccount,
    setDefaultAccount,
  } = useDeepSeekAccount();

  const handleAccountSelect = (value: string) => {
    onAccountSelect?.(value === "none" ? null : value);
  };

  const handleRemoveAccount = async (
    accountId: string,
    e: React.MouseEvent,
  ) => {
    e.stopPropagation();
    e.preventDefault();
    try {
      await removeAccountAndUpdateSelection({
        accountId,
        selectedAccountId,
        removeAccount,
        onAccountSelect,
      });
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    }
  };

  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    event.stopPropagation();
    if (isAddingAccount || checking) return;
    const nextIdentifier = identifier.trim();
    const nextAccessToken = accessToken.trim();
    if (!nextAccessToken) {
      return;
    }
    try {
      const account = await addAccount({
        accountId: updating,
        verify: true,
        identifier: nextIdentifier || null,
        accessToken: nextAccessToken,
      });
      setChecks((old) => ({
        ...old,
        [account.id]: {
          status: "valid",
          checkedAt: Date.now(),
          needsNormalization: false,
        },
      }));
      setUpdating(undefined);
      onAccountSelect?.(account.id);
      setIdentifier("");
      setAccessToken("");
      accountForm.show(false);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    }
  };

  return (
    <div className={`space-y-4 ${className || ""}`}>
      <div className="flex items-center justify-between">
        <Label>{t("deepseekAccount.authStatus", "DeepSeek 账号")}</Label>
        <Badge variant="secondary">
          {hasAnyAccount
            ? t("deepseekAccount.accountCount", {
                count: accounts.length,
                defaultValue: `${accounts.length} 个账号`,
              })
            : t("deepseekAccount.notAuthenticated", "未登录")}
        </Badge>
      </div>

      {hasAnyAccount && showLoggedInAccounts && (
        <div className="space-y-2">
          <Label className="text-sm text-muted-foreground">
            {t("deepseekAccount.loggedInAccounts", "已登录账号")}
          </Label>
          <div className="space-y-1">
            {accounts.map((account) => (
              <div
                key={account.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/30 p-2"
              >
                <div className="flex min-w-0 items-center gap-2">
                  <User className="h-5 w-5 shrink-0 text-muted-foreground" />
                  <span className="truncate text-sm font-medium">
                    {account.login}
                  </span>
                  {defaultAccountId === account.id && (
                    <Badge variant="secondary" className="text-xs">
                      {t("deepseekAccount.defaultAccount", "默认")}
                    </Badge>
                  )}
                  {selectedAccountId === account.id && (
                    <Badge variant="outline" className="text-xs">
                      {t("deepseekAccount.selected", "已选中")}
                    </Badge>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-1">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={!!checking || isAddingAccount}
                    onClick={() => void verify(account.id)}
                  >
                    {checking === account.id && (
                      <Loader2 className="h-4 w-4 animate-spin" />
                    )}
                    {t("deepseekAccount.verify")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={!!checking || isAddingAccount}
                    onClick={() => {
                      setUpdating(account.id);
                      setIdentifier(account.login);
                      setAccessToken("");
                      accountForm.setOpen(true);
                    }}
                  >
                    {t("deepseekAccount.update")}
                  </Button>
                  {defaultAccountId !== account.id && (
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2 text-xs text-muted-foreground"
                      onClick={() => setDefaultAccount(account.id)}
                      disabled={isSettingDefaultAccount}
                    >
                      {t("deepseekAccount.setAsDefault", "设为默认")}
                    </Button>
                  )}
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    className="h-7 w-7 text-muted-foreground hover:text-red-500"
                    onClick={(e) => void handleRemoveAccount(account.id, e)}
                    disabled={
                      isRemovingAccount ||
                      !!checking ||
                      isAddingAccount ||
                      updating === account.id
                    }
                    title={t("deepseekAccount.removeAccount", "移除账号")}
                  >
                    <X className="h-4 w-4" />
                  </Button>
                </div>
                <p
                  className="w-full text-xs text-muted-foreground"
                  role="status"
                >
                  {t(
                    `deepseekAccount.${checks[account.id]?.status ?? "unverified"}`,
                  )}
                  {checks[account.id] &&
                    " · " +
                      new Date(checks[account.id].checkedAt).toLocaleString()}
                  {checks[account.id]?.needsNormalization &&
                    " · " + t("deepseekAccount.normalize")}
                </p>
              </div>
            ))}
          </div>
        </div>
      )}

      {hasAnyAccount && onAccountSelect && (
        <div className="space-y-2">
          <Label className="text-sm text-muted-foreground">
            {t("deepseekAccount.selectAccount", "选择账号")}
          </Label>
          <Select
            value={selectedAccountId || "none"}
            onValueChange={handleAccountSelect}
          >
            <SelectTrigger>
              <SelectValue
                placeholder={t(
                  "deepseekAccount.selectAccountPlaceholder",
                  "选择一个 DeepSeek 账号",
                )}
              />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="none">
                <span className="text-muted-foreground">
                  {t("deepseekAccount.useDefaultAccount", "使用默认账号")}
                </span>
              </SelectItem>
              {accounts.map((account) => (
                <SelectItem key={account.id} value={account.id}>
                  <div className="flex items-center gap-2">
                    <User className="h-4 w-4 text-muted-foreground" />
                    <span>{account.login}</span>
                  </div>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      )}

      {error && (
        <p className="break-words text-sm text-red-500" role="alert">
          {error}
        </p>
      )}

      {accountForm.open && (
        <form className="space-y-3" onSubmit={handleSubmit}>
          <div className="space-y-2">
            <Label htmlFor="deepseek-identifier">
              {t("deepseekAccount.identifier", "账号标识（可选）")}
            </Label>
            <Input
              id="deepseek-identifier"
              type="text"
              disabled={!!updating}
              value={identifier}
              onChange={(event) => setIdentifier(event.currentTarget.value)}
              autoComplete="off"
              placeholder={t(
                "deepseekAccount.identifierPlaceholder",
                "邮箱、手机号或自定义名称",
              )}
            />
          </div>
          <div className="space-y-2">
            <Label htmlFor="deepseek-access-token">
              {t("deepseekAccount.accessToken", "Access Token")}
            </Label>
            <p className="text-xs text-muted-foreground">
              {t("deepseekAccount.tokenHint")}
            </p>
            <Input
              id="deepseek-access-token"
              type="password"
              disabled={isAddingAccount}
              value={accessToken}
              onChange={(event) => setAccessToken(event.currentTarget.value)}
              autoComplete="off"
              placeholder={t(
                "deepseekAccount.accessTokenPlaceholder",
                "粘贴 DeepSeek access token",
              )}
              required
            />
          </div>
          <div className="flex gap-2">
            <Button
              type="submit"
              variant="outline"
              className="flex-1"
              disabled={isAddingAccount || !!checking || !accessToken.trim()}
            >
              {isAddingAccount ? (
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
              ) : (
                <Plus className="mr-2 h-4 w-4" />
              )}
              {t("deepseekAccount.verifySave")}
            </Button>
            <Button
              type="button"
              variant="ghost"
              aria-expanded={true}
              disabled={isAddingAccount}
              onClick={() => {
                setUpdating(undefined);
                setAccessToken("");
                setIdentifier("");
                accountForm.setOpen(false);
              }}
            >
              {t("common.cancel", "取消")}
            </Button>
          </div>
        </form>
      )}

      {!accountForm.open && (
        <Button
          type="button"
          aria-expanded={false}
          onClick={() => {
            setUpdating(undefined);
            setIdentifier("");
            setAccessToken("");
            accountForm.setOpen(true);
          }}
          className="w-full"
          variant="outline"
        >
          <Plus className="mr-2 h-4 w-4" />
          {hasAnyAccount
            ? t("deepseekAccount.importAnotherAccount", "导入其他账号")
            : t("deepseekAccount.importAccount", "导入账号")}
        </Button>
      )}
    </div>
  );
};
