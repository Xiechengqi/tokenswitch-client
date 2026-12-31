import { readFileSync } from "node:fs";
import resolveConfig from "tailwindcss/resolveConfig";
import { expect, it } from "vitest";
import config from "../tailwind.config.cjs";

const css = readFileSync(import.meta.dirname + "/server-theme.css", "utf8");

const { textColor } = resolveConfig(config).theme;

function luminance(rgb: number[]) {
  const [r, g, b] = rgb.map(channel => {
    const c = channel / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function checkContrast(label: string, text: number[], background: number[]) {
  const a = luminance(text);
  const b = luminance(background);
  expect.soft((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05), label).toBeGreaterThanOrEqual(4.5);
}

it.each([":root", ".dark"])("%s keeps small text readable", selector => {
  const block = css.split(selector + " {")[1].split("}")[0];
  function rgb(name: string) {
    const hsl = block.match(new RegExp("--" + name + ":\\s*([^;]+);"))![1];
    const { style } = document.createElement("span");
    style.color = `hsl(${hsl})`;
    return style.color.match(/\d+/g)!.map(Number);
  }

  const colors = [
    "foreground", "muted-foreground", "danger", "success", "warning",
    textColor.primary.DEFAULT, textColor.destructive.DEFAULT,
  ].map(name => name.match(/var\(--([\w-]+)\)/)?.[1] ?? name);
  const red = rgb("destructive");
  checkContrast("destructive button", rgb("destructive-foreground"), red);
  for (const base of ["background", "card", "muted"]) {
    const surface = rgb(base);
    for (const alpha of [0, 0.05, 0.1]) {
      const bg = surface.map((c, i) => Math.round(c * (1 - alpha) + red[i] * alpha));
      for (const variable of colors) {
        checkContrast(`${variable} on ${base} + ${alpha} destructive`, rgb(variable), bg);
      }
    }
  }
});

it("keeps inactive tabs at full opacity", () => {
  const tabs = readFileSync(import.meta.dirname + "/components/ui/tabs.tsx", "utf8");
  expect(tabs).not.toMatch(/(?:^|\s)(?:data-\[state=inactive\]:)?opacity-/);
});
