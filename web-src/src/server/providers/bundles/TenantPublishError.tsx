import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";

export function TenantPublishError({ detail, disabled, retry }: {
  detail?: string;
  disabled?: boolean;
  retry: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="min-w-0 space-y-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-950 dark:border-amber-900 dark:bg-amber-950/40 dark:text-amber-200">
      <p role="status">{t("provider.publishRetry")}</p>
      <Button type="button" variant="outline" className="focus-visible:ring-inset" disabled={disabled} onClick={retry}>
        {t("common.retry")}
      </Button>
      {detail && (
        <details>
          <summary className="cursor-pointer focus-visible:outline-offset-[-2px]">{t("bundleActions.diagnose")}</summary>
          <p className="mt-1 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]">{detail}</p>
        </details>
      )}
    </div>
  );
}
