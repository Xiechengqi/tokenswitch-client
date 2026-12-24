import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ProviderIcon } from "./ProviderIcon";

describe("ProviderIcon", () => {
  it("draws black marks in the text color and keeps brand colors", () => {
    const html = (color: string) => renderToStaticMarkup(<ProviderIcon icon="openai" name="OpenAI" color={color} />);
    for (const black of ["#000000", "#111827"]) expect(html(black)).not.toContain(black);
    expect(html("#00A67E")).toContain("color:#00A67E");
  });
});
