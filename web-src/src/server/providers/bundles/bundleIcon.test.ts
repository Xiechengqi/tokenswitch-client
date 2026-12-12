import { describe, expect, it } from "vitest";

import { getIcon, hasIcon, iconList } from "@/icons/extracted";
import { searchIcons } from "@/icons/extracted/metadata";
import { serverProviderPresetForProfile } from "@/server/directProviderPresets";
import { resolveBundleIcon } from "./bundleIcon";

describe("Custom Provider icon", () => {
  it("registers a neutral inline icon that can also be selected and searched", () => {
    expect(hasIcon("custom")).toBe(true);
    expect(getIcon("custom")).toContain("currentColor");
    expect(iconList).toContain("custom");
    expect(searchIcons("Custom Provider")).toContain("custom");
  });

  it("uses Custom for missing icons without rewriting explicit existing icons", () => {
    for (const icon of [undefined, null, "", " "]) {
      expect(resolveBundleIcon("family.custom_http", icon)).toBe("custom");
    }
    for (const icon of ["anthropic", "claude", "openai", "deepseek", "custom"]) {
      expect(resolveBundleIcon("family.custom_http", icon)).toBe(icon);
    }
  });

  it("uses the shared catalog for all family defaults", () => {
    expect(resolveBundleIcon("family.workbuddy_oauth")).toBe("workbuddy");
    expect(resolveBundleIcon("family.codebuddy_oauth")).toBe("codebuddy");
    expect(resolveBundleIcon("family.openai_oauth")).toBe("openai");
    expect(resolveBundleIcon("family.minimax_cn")).toBe("minimax");
    expect(resolveBundleIcon("family.not_known")).toBeUndefined();
  });
});

it("replaces the old Zen placeholder while preserving custom choices", () => {
  expect(resolveBundleIcon("family.opencode_zen", "custom")).toBe("opencode");
  expect(resolveBundleIcon("family.opencode_zen")).toBe("opencode");
  expect(resolveBundleIcon("family.opencode_zen", "openai")).toBe("openai");
  expect(hasIcon("opencode")).toBe(true);
  expect(getIcon("opencode")).toContain("currentColor");
  expect(searchIcons("OpenCode")).toContain("opencode");
});

it("uses the Devin logo for the original placeholder and keeps explicit brand choices", () => {
  expect(resolveBundleIcon("family.devin_oauth", "custom")).toBe("devin");
  expect(resolveBundleIcon("family.devin_oauth", "grok")).toBe("grok");
  expect(getIcon("devin")).toContain('viewBox="0 0 425 425"');
});

it("uses the catalog marks across Muse creation presets and preserves saved icon choices", () => {
  for (const [family, icon, apps] of [
    ["muse_oauth", "meta", ["claude", "codex", "gemini"]],
    ["muse_web", "muse", ["claude", "codex"]],
  ] as const) {
    expect(resolveBundleIcon(`family.${family}`)).toBe(icon);
    for (const app of apps) {
      expect(serverProviderPresetForProfile(`${app}.${family}`)?.icon).toBe(icon);
    }
    expect(resolveBundleIcon(`family.${family}`, "custom")).toBe("custom");
    expect(resolveBundleIcon(`family.${family}`, "openai")).toBe("openai");
  }
  expect(iconList).toContain("muse");
  expect(searchIcons("Muse Web")).toContain("muse");
});
