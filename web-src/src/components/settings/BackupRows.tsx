import { useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";

export function BackupRows<T>({ items, children }: {
  items: T[];
  children: (item: T) => ReactNode;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const limited = !expanded && items.length >= 20;

  return (
    <>
      <ul className="space-y-1.5">
        {(limited ? items.slice(0, 10) : items).map(children)}
      </ul>
      {limited && (
        <Button variant="outline" size="sm" className="mt-3" onClick={() => setExpanded(true)}>
          {t("settings.backupManager.showAll", { count: items.length })}
        </Button>
      )}
    </>
  );
}
