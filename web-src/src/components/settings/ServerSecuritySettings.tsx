import { useState } from "react";
import { Loader2, Shield } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { isRemoteWebMode } from "@/lib/api/auth";
import { changeServerPassword } from "@/lib/server-legacy-api";
import {
  clearRouterSessionTokens,
  SERVER_AUTH_EXPIRED_EVENT,
} from "@/lib/routerAuth";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { writeToken } from "@/lib/runtime";
import { SecretInput } from "@/server/ui/SecretInput";

export function ServerSecuritySettings({
  prompt = false,
}: { prompt?: boolean } = {}) {
  const { t } = useTranslation();
  const { passwordConfigured } = useWorkspaceScope();
  const [newPassword, setNewPassword] = useState("");
  const [busy, setBusy] = useState(false);

  const [confirmation, setConfirmation] = useState("");
  const [verify, setVerify] = useState(false);
  async function change(disable = false) {
    const trimmedNew = newPassword.trim();
    if (!disable && Array.from(trimmedNew).length < 8) {
      toast.error(
        t("settings.serverSecurity.passwordMinLength", {
          defaultValue: "新密码至少 8 位",
        }),
      );
      return;
    }

    if (!disable && prompt && confirmation !== newPassword) {
      toast.error(t("activation.mismatch"));
      return;
    }
    setBusy(true);
    try {
      await changeServerPassword(trimmedNew, disable);
      setNewPassword("");
      writeToken(null);
      if (isRemoteWebMode()) {
        clearRouterSessionTokens();
      }
      toast.success(
        disable
          ? t("activation.disabled")
          : t("settings.serverSecurity.passwordChangedSignOut", {
              defaultValue: "密码已修改，请使用新密码重新登录",
            }),
      );
      window.dispatchEvent(new CustomEvent(SERVER_AUTH_EXPIRED_EVENT));
    } catch (reason) {
      setVerify(true);
      toast.error(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="space-y-4">
      <form
        className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-border bg-card/50 p-4"
        onSubmit={(e) => {
          e.preventDefault();
          e.stopPropagation();
          void change();
        }}
      >
        <input
          type="text"
          name="username"
          autoComplete="username"
          defaultValue="admin"
          tabIndex={-1}
          aria-hidden="true"
          className="sr-only"
          readOnly
        />
        <div className="flex min-w-0 items-center gap-3">
          <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-background ring-1 ring-border">
            <Shield className="h-4 w-4 text-amber-500" />
          </div>
          <div className="space-y-1">
            <p className="text-sm font-medium leading-none">
              {t("settings.serverSecurity.changePasswordTitle", {
                defaultValue: "密码修改",
              })}
            </p>
            <p className="text-xs text-muted-foreground">
              {passwordConfigured === false
                ? t("settings.serverSecurity.enablePasswordDescription")
                : t("settings.serverSecurity.changePasswordDescription", {
                    defaultValue: "修改管理员登录密码",
                  })}
            </p>
          </div>
        </div>

        <div
          className={
            prompt ? "grid w-full gap-3" : "flex flex-wrap items-center gap-2"
          }
        >
          <SecretInput
            id="server-new-password"
            type="password"
            autoComplete="new-password"
            aria-label={t("settings.serverSecurity.newPassword", {
              defaultValue: "新密码",
            })}
            placeholder={t("settings.serverSecurity.newPassword", {
              defaultValue: "新密码",
            })}
            className={prompt ? "h-10 w-full" : "h-9 w-44 sm:w-52"}
            value={newPassword}
            onChange={(event) => setNewPassword(event.target.value)}
          />
          {prompt && (
            <SecretInput
              type="password"
              autoComplete="new-password"
              aria-label={t("activation.confirm")}
              placeholder={t("activation.confirm")}
              value={confirmation}
              onChange={(e) => setConfirmation(e.target.value)}
            />
          )}
          <Button
            type="submit"
            size="sm"
            className="h-9 shrink-0"
            disabled={busy || !newPassword.trim()}
          >
            {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : null}
            {t("common.save", { defaultValue: "保存" })}
          </Button>
        </div>
        {passwordConfigured && (
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={() => {
              if (window.confirm(t("activation.disableConfirm")))
                void change(true);
            }}
          >
            {t("activation.disable")}
          </Button>
        )}
      </form>
      {verify && (
        <p role="alert" className="text-sm">
          {t("activation.required")}
        </p>
      )}
      {isRemoteWebMode() && !prompt && (
        <a
          className="text-sm underline"
          target="_blank"
          rel="noopener noreferrer"
          href="/?verify-password=1"
        >
          {t("activation.verify")}
        </a>
      )}
    </section>
  );
}
