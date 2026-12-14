import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import i18n from "@/i18n";
import { useSettingsForm } from "./useSettingsForm";

const query = vi.hoisted(() => ({
  data: { language: "zh" },
  isLoading: false,
  isError: false,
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

it("protects the draft through read errors, identical refreshes and a conflicting version", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const root = createRoot(document.createElement("div"));
  let form!: ReturnType<typeof useSettingsForm>;
  function Form() {
    form = useSettingsForm();
    return null;
  }
  const render = () => act(async () => root.render(<Form />));
  try {
    query.isPlaceholderData = true;
    await render();
    expect(form.canSave).toBe(false);
    query.data = { language: "zh" };
    query.isPlaceholderData = false;
    await render();
    expect(form.canSave).toBe(true);
    act(() => form.updateSettings({ language: "ja" }));
    query.isError = true;
    await render();
    expect(form.loadFailed).toBe(true);
    expect(form.canSave).toBe(false);
    expect(form.settings?.language).toBe("ja");
    query.data = { language: "zh" };
    query.isError = false;
    await render();
    expect(form.isDirty).toBe(true);
    expect(form.canSave).toBe(true);
    expect(form.settings?.language).toBe("ja");
    query.data = { language: "en" };
    await render();
    expect(form.conflict).toBe(true);
    expect(form.canSave).toBe(false);
    expect(form.settings?.language).toBe("ja");
    act(() => form.discardDraft());
    expect(form.settings?.language).toBe("en");
    expect(form.canSave).toBe(true);
    expect(form.isDirty).toBe(false);
  } finally {
    act(() => root.unmount());
    localStorage.removeItem("language");
    vi.unstubAllGlobals();
  }
});
