import { act } from "react";
import i18n from "@/i18n";

export async function openModelDetails(container: Element) {
  const trigger = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("providerBundle.modelDetails")}"]`)!;
  if (trigger.getAttribute("aria-expanded") !== "true") await act(async () => trigger.click());
  return document.querySelector<HTMLElement>("[data-policy-detail]")!;
}
