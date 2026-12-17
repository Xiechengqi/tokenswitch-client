import { expect, it } from "vitest";
import { moveVisibleBundle } from "./bundleFilters";

it("reorders only the filtered slots while sending the complete order", () => {
  const bundles = ["a", "hidden", "b", "c", "hidden2"].map(id => ({ id }));
  const visible = bundles.filter(bundle => !bundle.id.startsWith("hidden"));
  expect(moveVisibleBundle(bundles, visible, 2, 0).map(bundle => bundle.id))
    .toEqual(["c", "hidden", "a", "b", "hidden2"]);
  expect(moveVisibleBundle(bundles, bundles, 0, 2).map(bundle => bundle.id))
    .toEqual(["hidden", "b", "a", "c", "hidden2"]);
  expect(bundles[0].id).toBe("a");
});
