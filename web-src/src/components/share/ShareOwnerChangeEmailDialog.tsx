import { emailAuthApi } from "@/lib/api/emailAuth";
import { toast } from "sonner";
import { useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useEmailAuthChangeOwnerEmailMutation } from "@/lib/query/emailAuth";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";

interface ShareOwnerChangeEmailDialogProps {
  open: boolean;
  currentEmail: string | null;
  onOpenChange: (open: boolean) => void;
}

export function ShareOwnerChangeEmailDialog({
  open,
  currentEmail,
  onOpenChange,
}: ShareOwnerChangeEmailDialogProps) {
  const { t } = useTranslation();
  const codeInput = useRef<HTMLInputElement>(null);
  const [codeError, setCodeError] = useState("");
  const changeOwnerMutation = useEmailAuthChangeOwnerEmailMutation(
    (message) => {
      setCodeError(message);
      codeInput.current?.focus();
    },
    () => onOpenChange(false),
  );
  const [code, setCode] = useState("");
  const [sending, setSending] = useState(false);
  const [newEmail, setNewEmail] = useState("");

  useEffect(() => {
    if (open) {
      setNewEmail("");
      setCode("");
      setCodeError("");
    }
  }, [open]);

  const normalizedCurrentEmail = currentEmail?.trim().toLowerCase() ?? "";
  const normalizedNewEmail = newEmail.trim().toLowerCase();
  const canSubmitChange =
    Boolean(normalizedCurrentEmail) &&
    Boolean(normalizedNewEmail) &&
    normalizedNewEmail !== normalizedCurrentEmail;

  const handleChangeOwner = () => {
    if (changeOwnerMutation.isPending || !canSubmitChange || !/^\d{6}$/.test(code)) return;
    changeOwnerMutation.mutate({
      currentEmail: normalizedCurrentEmail,
      newEmail: normalizedNewEmail,
      code,
    });
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-md">
        <DialogHeader className="relative pr-12">
          <DialogTitle>
            {t("share.ownerChange.title", {
              defaultValue: "Change Owner Email",
            })}
          </DialogTitle>
          <DialogDescription>
            {t("share.ownerChange.description", {
              defaultValue:
                "Verify the new owner email before transferring this Client.",
            })}
          </DialogDescription>
          <DialogClose
            className="absolute right-0 top-0 rounded-full p-1.5 hover:bg-muted transition-colors focus:outline-none focus:ring-2 focus:ring-primary focus:ring-offset-2"
            aria-label={t("common.close", { defaultValue: "Close" })}
          >
            <X className="h-4 w-4 text-muted-foreground" />
          </DialogClose>
        </DialogHeader>

        <div className="space-y-5 px-6 py-5">
          <p className="text-sm text-muted-foreground [overflow-wrap:anywhere]">
            {t("share.ownerChange.currentOwner", { email: normalizedCurrentEmail })}
          </p>
          <div className="space-y-2">
            <Label htmlFor="share-owner-new-email">
              {t("share.ownerChange.newEmailLabel", {
                defaultValue: "New owner email",
              })}
            </Label>
            <Input
              id="share-owner-new-email"
              type="email"
              value={newEmail}
              onChange={(event) => {
                setNewEmail(event.currentTarget.value);
                setCodeError("");
              }}
              placeholder="name@example.com"
              autoComplete="off"
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  handleChangeOwner();
                }
              }}
            />
          </div>
          <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-2">
            <Input
              ref={codeInput}
              aria-invalid={Boolean(codeError)}
              aria-describedby={codeError ? "share-owner-code-error" : undefined}
              aria-label={t("server.auth.clientWeb.verificationCode")}
              placeholder={t("server.auth.clientWeb.verificationCode")}
              inputMode="numeric"
              autoComplete="one-time-code"
              value={code}
              maxLength={6}
              onChange={(event) => {
                setCode(event.currentTarget.value);
                setCodeError("");
              }}
            />
            <Button
              type="button"
              disabled={sending || !canSubmitChange}
              onClick={async () => {
                setSending(true);
                try {
                  await emailAuthApi.requestCode(normalizedNewEmail);
                  setCodeError("");
                  toast.success(t("server.auth.clientWeb.codeSent"));
                } catch {
                  toast.error(t("connection.emailFailed"));
                } finally {
                  setSending(false);
                }
              }}
            >
              {t("server.auth.clientWeb.sendCode")}
            </Button>
            {codeError && (
              <p id="share-owner-code-error" role="alert" className="col-span-2 text-sm text-destructive">
                {codeError}
              </p>
            )}
          </div>
          {normalizedNewEmail === normalizedCurrentEmail ? (
            <div className="text-xs text-amber-700 dark:text-amber-400">
              {t("share.ownerChange.sameEmailHint", {
                defaultValue:
                  "The new owner email must be different from the current owner.",
              })}
            </div>
          ) : null}
        </div>

        <DialogFooter className="gap-2">
          <Button
            type="button"
            variant="outline"
            onClick={() => onOpenChange(false)}
          >
            {t("common.close", { defaultValue: "Close" })}
          </Button>
          <Button
            type="button"
            onClick={handleChangeOwner}
            disabled={
              !canSubmitChange ||
              !/^\d{6}$/.test(code) ||
              changeOwnerMutation.isPending
            }
          >
            {t("share.ownerChange.submit", {
              defaultValue: "Change Owner",
            })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
