import { useTranslation } from "react-i18next";
import type { ShareRecord } from "@/lib/api/share";
import { WholeRentalNote } from "@/server/providers/bundles/WholeRentalNote";
import { MarketSaleLine } from "./MarketSale";

export function ShareAccess({ share }: { share: ShareRecord }) {
  const { t } = useTranslation();
  const authorized = Object.values(share.userGrants ?? {}).filter(
    (grant) => (grant.role === "shareto" || grant.role?.startsWith("token_market")) && grant.active !== false,
  );
  const seats = authorized.filter(g => g.manager === "routerShareMarket").length;
  const sale = share.marketSale;
  const listed = !!sale && [sale.daily, sale.token].some(({ status }) => status !== "unlisted");
  // What is on the market is not "only me"; the sale line below says who else.
  const accessNote = [
    share.freeAccess
      ? t("share.freeAccess.public")
      : authorized.length
        ? t("providerEdit.grants", { count: authorized.length })
        : !listed && t("bundleActions.onlyMe"),
    seats > 0 && !share.wholeRental && !sale && t("bundleActions.seats", { count: seats }),
  ].filter(Boolean).join(" · ");

  return (
    <>
      {accessNote && (!share.routerSync || share.routerSync.status === "synced") && (
        <p className="text-xs text-muted-foreground">
          {accessNote}
        </p>
      )}
      {sale ? <MarketSaleLine sale={sale} /> : null}
      {share.wholeRental ? <WholeRentalNote rental={share.wholeRental} /> : null}
    </>
  );
}
