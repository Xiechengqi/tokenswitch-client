import { errorDetail } from "@/utils/errorUtils";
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
import {
  ClipboardPaste,
  ExternalLink,
  Loader2,
  Plus,
  User,
  X,
} from "lucide-react";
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
  const tokenInput = React.useRef<HTMLInputElement>(null);
  const [importError, setImportError] = React.useState<string>();
  const [pasting, setPasting] = React.useState(false);
  const [pasteHint, setPasteHint] = React.useState<
    "manualPaste" | "emptyClipboard" | "pasted"
  >();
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

  const busy = !!checking || isAddingAccount || pasting;

  // A failed paste leaves the masked draft intact. Never submit that old value by mistake.
  const canSubmit =
    !busy &&
    !!accessToken.trim() &&
    importError !== "badFormat" &&
    (!pasteHint || pasteHint === "pasted");

  const resetToken = () => {
    setImportError(undefined);
    setAccessToken("");
    setPasteHint(undefined);
  };

  // Reading the clipboard never submits a credential. Only the form can do that.
  const pasteToken = async () => {
    const input = tokenInput.current;
    if (!input || busy) return;
    setPasting(true);
    setPasteHint(undefined);
    try {
      const text = (await navigator.clipboard.readText()).trim();
      if (tokenInput.current !== input) return;
      if (/[\r\n]/.test(text)) {
        setImportError("badFormat");
      } else if (text) {
        setImportError(undefined);
        setAccessToken(text);
        setPasteHint("pasted");
      } else {
        setPasteHint("emptyClipboard");
      }
    } catch {
      setPasteHint("manualPaste");
    } finally {
      setPasting(false);
      input.focus();
    }
  };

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
    if (!canSubmit) return;
    const nextIdentifier = identifier.trim();
    const nextAccessToken = accessToken.trim();
    setImportError(undefined);
    setPasteHint(undefined);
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
      toast.success(
        t(updating ? "deepseekAccount.updated" : "deepseekAccount.saved"),
      );
      setUpdating(undefined);
      onAccountSelect?.(account.id);
      setIdentifier("");
      resetToken();
      accountForm.show(false);
    } catch (error) {
      const message = errorDetail(error);
      const failure =
        /DeepSeek verification failed \((invalid|blocked|network_error|unknown)\)/.exec(
          message,
        );
      setImportError(
        failure?.[1] ??
          (message.includes("Expected a DeepSeek Web access token")
            ? "badFormat"
            : "saveFailed"),
      );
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
                    disabled={busy}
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
                    disabled={busy}
                    onClick={() => {
                      setUpdating(account.id);
                      setIdentifier(account.login);
                      resetToken();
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
                    className="h-7 w-7 text-muted-foreground hover:text-destructive"
                    onClick={(e) => void handleRemoveAccount(account.id, e)}
                    disabled={
                      isRemovingAccount || busy || updating === account.id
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
        <p className="break-words text-sm text-destructive" role="alert">
          {error}
        </p>
      )}

      {accountForm.open && (
        <form className="space-y-3" onSubmit={handleSubmit}>
          <Button asChild size="sm" variant="outline">
            <a
              href="https://chat.deepseek.com/"
              target="_blank"
              rel="noopener noreferrer"
            >
              {t("deepseekAccount.openChat")}
              <ExternalLink className="h-4 w-4" aria-hidden="true" />
            </a>
          </Button>
          <div className="space-y-2">
            <Label htmlFor="deepseek-identifier">
              {t("deepseekAccount.identifier", "账号标识（可选）")}
            </Label>
            <Input
              id="deepseek-identifier"
              type="text"
              disabled={!!updating || isAddingAccount}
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
            <p
              id="deepseek-token-hint"
              className="text-xs leading-relaxed text-muted-foreground"
            >
              {t("deepseekAccount.tokenHint")}
            </p>
            <details className="rounded-md border border-input bg-muted/30 text-sm">
              <summary className="cursor-pointer rounded-md px-3 py-2 font-medium hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring">
                {t("deepseekAccount.tokenHelpTitle")}
              </summary>
              <ol className="list-decimal space-y-1.5 break-words pb-3 pl-8 pr-3 text-xs leading-relaxed">
                <li>{t("deepseekAccount.tokenHelpLogin")}</li>
                <li>{t("deepseekAccount.tokenHelpFormat")}</li>
                <li>{t("deepseekAccount.tokenHelpSave")}</li>
              </ol>
            </details>
            <div className="flex items-center gap-2">
              <Input
                ref={tokenInput}
                id="deepseek-access-token"
                aria-describedby="deepseek-token-hint deepseek-paste-hint"
                className="min-w-0 flex-1"
                type="password"
                disabled={isAddingAccount}
                readOnly={pasting}
                onPaste={(event) => {
                  // A password input would silently concatenate separate lines.
                  if (
                    /[\r\n]/.test(
                      event.clipboardData.getData("text/plain").trim(),
                    )
                  ) {
                    event.preventDefault();
                    setPasteHint(undefined);
                    setImportError("badFormat");
                  }
                }}
                value={accessToken}
                onChange={(event) => {
                  setImportError(undefined);
                  setPasteHint(undefined);
                  setAccessToken(event.currentTarget.value);
                }}
                autoComplete="off"
                placeholder={t(
                  "deepseekAccount.accessTokenPlaceholder",
                  "粘贴 DeepSeek access token",
                )}
                required
              />
              <Button
                type="button"
                variant="outline"
                disabled={busy}
                onClick={pasteToken}
              >
                {pasting ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <ClipboardPaste className="h-4 w-4" />
                )}
                {t("deepseekAccount.paste")}
              </Button>
            </div>
            <p
              id="deepseek-paste-hint"
              role="status"
              className="text-xs text-muted-foreground empty:hidden"
            >
              {pasteHint && t(`deepseekAccount.${pasteHint}`)}
            </p>
          </div>
          {importError && (
            <p role="alert" className="text-sm text-destructive">
              {t(`deepseekAccount.${importError}`)}
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            <Button type="submit" className="flex-1" disabled={!canSubmit}>
              {isAddingAccount ? (
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
              ) : null}
              {t(
                isAddingAccount
                  ? "deepseekAccount.verifying"
                  : "deepseekAccount.verifySave",
              )}
            </Button>
            <Button
              type="button"
              variant="ghost"
              aria-expanded={true}
              disabled={isAddingAccount || pasting}
              onClick={() => {
                setUpdating(undefined);
                resetToken();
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
            resetToken();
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
