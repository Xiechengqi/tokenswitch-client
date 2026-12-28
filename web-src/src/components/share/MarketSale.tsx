import { Fragment } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import type { ShareMarketSale } from "@/lib/api/share";

export function marketInterruption(sale: ShareMarketSale | undefined, t: TFunction) {
  if (!sale || (!sale.affectedBuyers && sale.daily.status === "unlisted" && sale.token.status === "unlisted")) return;
  if (!sale.affectedBuyers) return t("share.marketSale.offSale");
  return t("share.marketSale.interruption", { count: sale.affectedBuyers });
}

function meteredPrice(ppm: number, t: TFunction) {
  if (ppm === 1_000_000) return t("share.marketSale.listPrice");
  if (ppm > 1_000_000) return t("share.marketSale.premium", { percent: (ppm - 1_000_000) / 10_000 });
  return t("share.marketSale.discount", { rate: ppm / 100_000, off: (1_000_000 - ppm) / 10_000 });
}

export function MarketSaleLine({ sale }: { sale: ShareMarketSale }) {
  const { t } = useTranslation();
  const { daily, token, dailyUrl, tokenUrl } = sale;
  const links: { href: string; label: string }[] = [];
  if (daily.status === "active") {
    const label = daily.whole
      ? t(daily.soldDailyUsd ? "share.marketSale.rented" : "share.marketSale.whole")
      : t("share.marketSale.daily", { sold: daily.soldDailyUsd, total: daily.totalDailyUsd });
    links.push({ href: dailyUrl, label });
  }
  if (token.status === "active") {
    links.push({ href: tokenUrl, label: meteredPrice(token.coefficientPpm!, t) });
  }
  if (links.length) links[0].label = t("share.marketSale.listed", { label: links[0].label });
  if (daily.status === "paused") links.push({ href: dailyUrl, label: t("share.marketSale.dailyPaused") });
  if (token.status === "paused") links.push({ href: tokenUrl, label: t("share.marketSale.tokenPaused") });
  if (token.status === "unavailable") links.push({ href: tokenUrl, label: t("share.marketSale.tokenUnavailable") });
  if (!links.length) {
    if (daily.canList !== true) return null;
    links.push({ href: dailyUrl, label: t("share.marketSale.sell") });
  }
  return (
    <p className="min-w-0 text-xs leading-5 text-muted-foreground">
      {links.map(({ href, label }, index) => (
        <Fragment key={href}>
          {index > 0 && " · "}
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="rounded-sm underline decoration-dotted underline-offset-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
          >
            {label}
          </a>
        </Fragment>
      ))}
    </p>
  );
}
