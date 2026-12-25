import { useTranslation } from "react-i18next";
import type { ShareWholeRental } from "@/lib/api/share";
import { cn } from "@/lib/utils";

const USED_UP_MILLI = 980;
const usd = (value: number) => "$" + value.toFixed(2);

/** The seller may check a rented account, up to an allowance the renter also sees. */
export function WholeRentalNote({ rental }: { rental: ShareWholeRental }) {
  const { t, i18n } = useTranslation();
  const over = rental.countedUsd >= rental.allowanceUsd;
  const near = rental.countedUsd >= rental.allowanceUsd * 0.8;
  // The window that frees the account last is the one worth naming.
  const full = rental.windows
    .filter((window) => window.usedMilli >= USED_UP_MILLI)
    .sort((a, b) => (b.resetsAtMs ?? 0) - (a.resetsAtMs ?? 0))[0];
  const window = full ? t("bundleActions.wholeWindow_" + full.name) : "";
  return (
    <>
      <p className={cn("text-xs", near ? "text-amber-700 dark:text-amber-400" : "text-muted-foreground")}>
        {t("bundleActions.wholeSelfUse", {
          used: usd(rental.countedUsd),
          allowance: usd(rental.allowanceUsd),
        })}
        {over ? " · " + t("bundleActions.wholeSelfUseOver") : null}
      </p>
      {full ? (
        <p className="text-xs text-amber-700 dark:text-amber-400">
          {full.resetsAtMs
            ? t("bundleActions.wholeLimit", {
                window,
                time: new Date(full.resetsAtMs).toLocaleString(i18n.language, {
                  month: "numeric",
                  day: "numeric",
                  hour: "2-digit",
                  minute: "2-digit",
                }),
              })
            : t("bundleActions.wholeLimitUnknown", { window })}
        </p>
      ) : null}
    </>
  );
}
