import { createContext, Fragment, useContext, type ComponentProps } from "react";
import { useTranslation } from "react-i18next";
import type { ProviderBundleView } from "@/lib/api/providers";
import { Select, SelectContent, SelectTrigger, SelectValue } from "@/components/ui/select";
import { OpenAccountService } from "./useAccountRemoval";

// The editor scopes this map to one account type and excludes its own service.
export const AccountServices = createContext<ReadonlyMap<string, ProviderBundleView[]>>(new Map());

export function useAccountUsageLabel() {
  const services = useContext(AccountServices);
  const { t } = useTranslation();
  return (id: string) => {
    const usedBy = services.get(id);
    if (!usedBy?.length) return "";
    return " · " + (usedBy.length === 1
      ? t("accounts.usedBy", { name: usedBy[0].name })
      : t("accounts.usedByMany", { count: usedBy.length }));
  };
}

export function AccountSelect({ id, children, placeholder, ...props }: ComponentProps<typeof Select> & {
  id?: string;
  placeholder: string;
}) {
  const { t } = useTranslation();
  return (
    <>
      <Select {...props} value={props.value ?? ""}>
        <SelectTrigger id={id} aria-label={t("accountAuth.selectAccount")} className="min-w-0 [&>span]:min-w-0 [&>span]:truncate">
          <SelectValue placeholder={placeholder} />
        </SelectTrigger>
        <SelectContent className="max-w-[calc(100vw-1rem)] [overflow-wrap:anywhere]">
          {children}
        </SelectContent>
      </Select>
      <AccountUsageHint id={props.value} />
    </>
  );
}

export function AccountUsageHint({ id }: { id?: string | null }) {
  const services = useContext(AccountServices);
  const open = useContext(OpenAccountService);
  const { t } = useTranslation();
  const usedBy = id && services.get(id);
  if (!usedBy || !usedBy.length) return null;
  return (
    <p className="min-w-0 text-sm text-foreground [overflow-wrap:anywhere]" role="status">
      {usedBy.slice(0, 3).map((service, index) => (
        <Fragment key={service.id}>
          {index > 0 && t("accounts.separator")}
          {t("accounts.quoteStart")}
          <button type="button" className="max-w-full whitespace-normal text-left font-medium underline underline-offset-2 focus-visible:outline focus-visible:outline-2 focus-visible:outline-primary"
            onClick={() => open(service)}>{service.name}</button>
          {t("accounts.quoteEnd")}
        </Fragment>
      ))}
      {usedBy.length > 3 && t("accounts.another", { count: usedBy.length - 3 })}
      {t(usedBy.length === 1 ? "accounts.shared" : "accounts.sharedMany")}
    </p>
  );
}
