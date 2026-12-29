import { createContext, useContext, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Badge } from "@/components/ui/badge";

// The editor knows the selected account. The login forms may also list other accounts.
export const AccountLoginExpired = createContext(false);

export function ManagedAccountBadge({ hasAnyAccount, selectionRequired, children }: {
  hasAnyAccount?: boolean;
  selectionRequired?: boolean;
  children?: ReactNode;
}) {
  const { t } = useTranslation();
  if (useContext(AccountLoginExpired)) {
    return (
      <Badge variant="outline" className="border-amber-500/50 bg-amber-500/10 text-amber-800 dark:text-amber-300">
        {t("accountRepair.invalid")}
      </Badge>
    );
  }
  if (!children) return null;
  return (
    <Badge
      variant={selectionRequired ? "destructive" : hasAnyAccount ? "default" : "secondary"}
      className={hasAnyAccount && !selectionRequired ? "bg-green-500 hover:bg-green-600" : ""}
    >
      {children}
    </Badge>
  );
}
