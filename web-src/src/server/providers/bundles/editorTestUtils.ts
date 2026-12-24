import { act } from "react";
import type { EditorSection } from "./EditorSectionNav";

const CARD_SECTIONS: Record<string, EditorSection> = {
  "#bundle-card-connection": "connection",
  "#bundle-card-repair": "connection",
  "#bundle-card-surfaces": "models",
  "#bundle-card-share": "access",
  "#bundle-card-clients": "access",
  "#bundle-card-diagnostics": "health",
  "#bundle-card-features": "advanced",
  "#bundle-card-account-ops": "advanced",
  "#bundle-card-identity": "advanced",
  "#bundle-card-transport": "advanced",
};

/** Goes to an editor section the way a user does; unknown selectors stay put. */
export async function visitSection(container: Element, target: string) {
  const section = CARD_SECTIONS[target] ?? target;
  const nav = container.querySelector<HTMLButtonElement>("#bundle-nav-" + section);
  if (nav && nav.getAttribute("aria-selected") !== "true") await act(async () => nav.click());
  // While creating, everything but the connection sits under one disclosure.
  const more = container.querySelector<HTMLButtonElement>("#bundle-more");
  if (CARD_SECTIONS[target] && section !== "connection" && more?.getAttribute("aria-expanded") === "false")
    await act(async () => more.click());
}
