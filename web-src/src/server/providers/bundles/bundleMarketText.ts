import type { TFunction } from "i18next";
import { APP_LABELS } from "./bundleApps";
import type { BundleSaveConfirmation } from "./bundleSave";

export function bundleMarketText(market: NonNullable<BundleSaveConfirmation["market"]>, t: TFunction) {
  const lines = market.impacts.map((impact) => {
    switch (impact.kind) {
      case "fixed":
        return t("providerBundle.marketEdit.fixed", {
          app: APP_LABELS[impact.app],
          before: impact.before ?? t("providerBundle.marketEdit.choice"),
          after: impact.after,
        });
      case "filter":
        return t("providerBundle.marketEdit.filter", { app: APP_LABELS[impact.app] });
      case "disabled":
        return t("providerBundle.marketEdit.disabled", { app: APP_LABELS[impact.app] });
      case "upstream":
        return t("providerBundle.marketEdit.upstream");
      case "metered":
        return t("providerBundle.marketEdit.metered");
    }
  });
  const timed = market.impacts.some(({ kind }) => kind === "fixed" || kind === "filter" || kind === "upstream");
  return {
    title: market.impacts.every(({ kind }) => kind === "metered")
      ? t("providerBundle.marketEdit.pause")
      : t("providerBundle.marketEdit.buyers", { count: market.buyers }),
    lines,
    details: timed ? [t(market.whole ? "providerBundle.marketEdit.whole" : "providerBundle.marketEdit.daily")] : [],
  };
}
