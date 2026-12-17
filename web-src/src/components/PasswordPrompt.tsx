import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogClose,
} from "@/components/ui/dialog";
import { Button } from "@/components/ui/button";
import { takePasswordPrompt } from "@/lib/embeddedAuth";
import { ServerSecuritySettings } from "./settings/ServerSecuritySettings";

export function PasswordPrompt() {
  const { t } = useTranslation();
  const [prompt, setPrompt] = useState<ReturnType<typeof takePasswordPrompt>>();
  useEffect(() => {
    const next = takePasswordPrompt();
    if (next) setPrompt(next);
  }, []);
  if (!prompt) return null;
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) setPrompt(undefined);
      }}
    >
      <DialogContent className="w-[calc(100%-2rem)] max-w-md overflow-y-auto rounded-lg">
        <DialogHeader>
          <DialogTitle>
            {t(
              prompt === "first"
                ? "activation.title"
                : "settings.serverSecurity.changePasswordTitle",
            )}
          </DialogTitle>
          <DialogDescription>{t("activation.hint")}</DialogDescription>
        </DialogHeader>
        <div className="grid gap-3 p-4">
          <ServerSecuritySettings prompt />
          <DialogClose asChild>
            <Button variant="ghost">{t("activation.skip")}</Button>
          </DialogClose>
        </div>
      </DialogContent>
    </Dialog>
  );
}
