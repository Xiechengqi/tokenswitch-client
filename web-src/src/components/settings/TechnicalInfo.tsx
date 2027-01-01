import type { ReactNode } from "react";
import { ChevronDown, Copy } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { copyText } from "@/lib/clipboard";
import { withErrorDetail } from "@/lib/providerErrors";
import { extractErrorMessage } from "@/utils/errorUtils";

export function CopyButton({ text }: { text: string }) {
  const { t } = useTranslation();
  return (
    <Button type="button" size="sm" variant="outline" onClick={async () => {
      try {
        await copyText(text);
        toast.success(t("common.copied"));
      } catch (error) {
        toast.error(withErrorDetail(t("connection.copyFailed"), extractErrorMessage(error)));
      }
    }}>
      <Copy className="h-4 w-4" />
      {t("common.copy")}
    </Button>
  );
}

export function TechnicalInfo({ children }: { children: ReactNode }) {
  const { t } = useTranslation();
  return (
    <Collapsible className="border-t border-border/50 pt-3">
      <CollapsibleTrigger className="flex items-center gap-2 text-sm text-muted-foreground [&[data-state=open]>svg]:rotate-180">
        {t("settings.technicalInfo")}
        <ChevronDown className="h-4 w-4" />
      </CollapsibleTrigger>
      <CollapsibleContent className="space-y-3 pt-3 text-xs text-muted-foreground">
        {children}
      </CollapsibleContent>
    </Collapsible>
  );
}
