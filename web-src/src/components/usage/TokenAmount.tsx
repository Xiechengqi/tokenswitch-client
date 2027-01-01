import { formatTokenAmount } from "@/utils/shareFormUtils";
import { fmtInt } from "./format";

export function TokenAmount({ value, locale }: { value: number; locale: string }) {
  const exact = fmtInt(value, locale);
  return <span role="group" title={exact} aria-label={exact}>
    <span aria-hidden>{formatTokenAmount(value, locale)}</span>
  </span>;
}
