import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { useSettingsForm } from "./useSettingsForm";

const query = vi.hoisted(() => ({
  data: { language: "zh" },
  isLoading: false,
  isPlaceholderData: true,
}));
vi.mock("@/lib/query", () => ({ useSettingsQuery: () => query }));

it("opening settings and changing the language never reapplies the temporary Chinese defaults", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("ja");
  localStorage.setItem("language", "ja");
  const container = document.createElement("div");
  const root = createRoot(container);
  function Form() {
    const { settings, isLoading, updateSettings } = useSettingsForm();
    if (isLoading) return null;
    return <button onClick={() => updateSettings({ language: "en" })}>{settings?.language}</button>;
  }
  try {
    await act(async () => root.render(<Form />));
    expect(i18n.language).toBe("ja");
    expect(localStorage.getItem("language")).toBe("ja");
    query.data = { language: "ja" };
    query.isPlaceholderData = false;
    await act(async () => root.render(<Form />));
    expect(container.textContent).toBe("ja");
    await act(async () => container.querySelector("button")!.click());
    expect(i18n.language).toBe("en");
    expect(container.textContent).toBe("en");
    expect(localStorage.getItem("language")).toBe("en");
  } finally {
    act(() => root.unmount());
    localStorage.removeItem("language");
    vi.unstubAllGlobals();
  }
});
