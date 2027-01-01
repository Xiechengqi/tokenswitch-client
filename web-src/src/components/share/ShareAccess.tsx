import { useTranslation } from "react-i18next";
import type { ShareRecord } from "@/lib/api/share";
import { WholeRentalNote } from "@/server/providers/bundles/WholeRentalNote";
import { MarketSaleLine } from "./MarketSale";

export function ShareAccess({ share, onShowPeople }: { share: ShareRecord; onShowPeople?: () => void }) {
  const { t } = useTranslation();
  const authorized = Object.values(share.userGrants ?? {}).filter(
    (grant) => (grant.role === "shareto" || grant.role?.startsWith("token_market")) && grant.active !== false,
  );
  const seats = authorized.filter(g => g.manager === "routerShareMarket").length;
  const sale = share.marketSale;
  const listed = !!sale && [sale.daily, sale.token].some(({ status }) => status !== "unlisted");
  const paused = authorized.filter(g => g.manager !== "routerShareMarket" && g.role === "shareto").length;
  const accessNote = (share.ownerOnly ? [
    t("share.ownerOnly.current"),
    share.freeAccess ? t("share.ownerOnly.public") : paused > 0 && t("share.ownerOnly.users", { count: paused }),
  ] : [
    share.freeAccess
      ? t("share.freeAccess.public")
      : authorized.length
        ? t("providerEdit.grants", { count: authorized.length })
        : !listed && t("bundleActions.onlyMe"),
    seats > 0 && !share.wholeRental && !sale && t("bundleActions.seats", { count: seats }),
  ]).filter(Boolean).join(" · ");

  return (
    <>
      {accessNote && (share.ownerOnly || !share.routerSync || share.routerSync.status === "synced") && (
        <p className="text-xs text-muted-foreground">
          {onShowPeople && !share.ownerOnly && !share.freeAccess && authorized.some(g => g.role === "shareto") ? (
            <button type="button" className="text-left text-primary underline underline-offset-2" onClick={onShowPeople}>
              {accessNote}
            </button>
          ) : accessNote}
        </p>
      )}
      {sale ? <MarketSaleLine sale={sale} /> : null}
      {share.wholeRental ? <WholeRentalNote rental={share.wholeRental} /> : null}
    </>
  );
}
