import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import i18n from "@/i18n";
import { normalizeShareRecord } from "@/utils/shareRecordNormalize";
import { WholeRentalNote } from "./WholeRentalNote";

const rental = (countedPicos: string, weekly: number) =>
  normalizeShareRecord({
    id: "s",
    wholeRental: {
      countedPicos,
      allowancePicos: "5000000000000",
      windows: [
        { name: "five_hour", usedMilli: 1000, resetsAtMs: null },
        { name: "seven_day", usedMilli: weekly, resetsAtMs: Date.UTC(2026, 11, 30, 8) },
      ],
    },
  })!.wholeRental!;

it("shows today's own use, warns at the allowance and names the window that is used up", async () => {
  await i18n.changeLanguage("zh");
  const text = renderToStaticMarkup(<WholeRentalNote rental={rental("800000000000", 400)} />);
  expect(text).toContain("今日自查 $0.80 / $5.00");
  expect(text).not.toContain("违规");
  expect(text).toContain("官方 5 小时限额已用完");
  const over = renderToStaticMarkup(<WholeRentalNote rental={rental("5200000000000", 990)} />);
  expect(over).toContain("违规");
  expect(over).toContain("官方每周限额已用完，12/30");
});

it("ignores a Share that is not rented out as a whole", () => {
  expect(normalizeShareRecord({ id: "s" })!.wholeRental).toBeUndefined();
});
