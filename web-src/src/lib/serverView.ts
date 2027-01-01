export const SERVER_VIEW_QUERY_PARAM = "view";
export const SERVER_VIEW_EMBED_PARAM = "embed";
export const SERVER_SETTINGS_SECTION_PARAM = "section";

export type SettingsTab = "general" | "connection" | "backup" | "advanced";

export function settingsTab(value?: string | null): SettingsTab {
  switch (value) {
    case "share":
    case "router":
    case "diagnostics":
    case "tunnel":
    case "connection":
      return "connection";
    case "proxy":
    case "advanced":
      return "advanced";
    case "backup":
      return "backup";
    default:
      return "general";
  }
}

/**
 * Settings sections other UI may link to, as `?view=settings&section=<id>`.
 * Each id is also the section's DOM id; the value is the tab that holds it.
 */
export const SERVER_SETTINGS_SECTIONS = {
  "server-storage": "advanced",
  "service-alerts": "general",
} as const;
export type ServerSettingsSection = keyof typeof SERVER_SETTINGS_SECTIONS;
export const SERVER_STORAGE_SETTINGS_SECTION: ServerSettingsSection =
  "server-storage";
export const SERVICE_ALERTS_SETTINGS_SECTION: ServerSettingsSection =
  "service-alerts";

export const SERVER_VIEWS = [
  "providers",
  "auth",
  "shares",
  "usage",
  "settings",
  "terminal",
] as const;

export type ServerView = (typeof SERVER_VIEWS)[number];

export function isServerView(value: string | null | undefined): value is ServerView {
  return (
    value === "providers" ||
    value === "auth" ||
    value === "shares" ||
    value === "usage" ||
    value === "settings" ||
    value === "terminal"
  );
}

export function requestedServerView(
  search: string | null | undefined,
): ServerView | null {
  if (!search) return null;
  const query = search.startsWith("?") ? search.slice(1) : search;
  const params = new URLSearchParams(query);
  const view = params.get(SERVER_VIEW_QUERY_PARAM);
  return isServerView(view) ? view : null;
}

export function isServerSettingsSection(
  value: string | null | undefined,
): value is ServerSettingsSection {
  return !!value && Object.prototype.hasOwnProperty.call(SERVER_SETTINGS_SECTIONS, value);
}

/** The settings section a deep link asks for; only with `view=settings`. */
export function requestedSettingsSection(
  search: string | null | undefined,
): ServerSettingsSection | null {
  if (requestedServerView(search) !== "settings") return null;
  const query = search!.startsWith("?") ? search!.slice(1) : search!;
  const section = new URLSearchParams(query).get(SERVER_SETTINGS_SECTION_PARAM);
  return isServerSettingsSection(section) ? section : null;
}

/** Reset only Client navigation parameters. Keep Router and launch context. */
export function serverBaseUrl(href: string): URL {
  const url = new URL(href);
  for (const key of [SERVER_VIEW_QUERY_PARAM, SERVER_SETTINGS_SECTION_PARAM, "tab", "add",
    "editBundle", "duplicateBundle", "diagnoseBundle", "connectBundle", "switchBundle"]) {
    url.searchParams.delete(key);
  }
  return url;
}

/**
 * This page's URL opened on one settings section. Other query parameters are
 * kept; an embed flag and any hash are dropped.
 */
export function serverSettingsSectionUrl(
  section: ServerSettingsSection,
  href: string,
): string {
  try {
    const url = serverBaseUrl(href);
    url.searchParams.set(SERVER_VIEW_QUERY_PARAM, "settings");
    url.searchParams.set(SERVER_SETTINGS_SECTION_PARAM, section);
    url.searchParams.delete(SERVER_VIEW_EMBED_PARAM);
    url.hash = "";
    return url.toString();
  } catch {
    return `?${SERVER_VIEW_QUERY_PARAM}=settings&${SERVER_SETTINGS_SECTION_PARAM}=${section}`;
  }
}

/**
 * True when a host page (the Router console window) already frames this app.
 * Embedded visits drop our own chrome so the terminal reads as a plain shell.
 */
export function isEmbeddedServerView(
  search: string | null | undefined,
): boolean {
  if (!search) return false;
  const query = search.startsWith("?") ? search.slice(1) : search;
  const value = new URLSearchParams(query).get(SERVER_VIEW_EMBED_PARAM);
  return value === "1" || value === "true";
}

export function clientWebTerminalUrl(baseUrl: string): string {
  const trimmed = baseUrl.trim();
  if (!trimmed) return trimmed;
  try {
    const url = serverBaseUrl(trimmed);
    url.searchParams.set(SERVER_VIEW_QUERY_PARAM, "terminal");
    url.searchParams.set(SERVER_VIEW_EMBED_PARAM, "1");
    return url.toString();
  } catch {
    const [withoutHash, hash = ""] = trimmed.split("#", 2);
    const separator = withoutHash.includes("?") ? "&" : "?";
    const next = `${withoutHash}${separator}${SERVER_VIEW_QUERY_PARAM}=terminal&${SERVER_VIEW_EMBED_PARAM}=1`;
    return hash ? `${next}#${hash}` : next;
  }
}

/** The public Router domain may differ from the internal registration URL. */
export function routerHome(router?: { domain?: string | null; url?: string | null }): string | undefined {
  const domain = router?.domain?.trim();
  const base = router?.url?.trim();
  try {
    const protocol = base?.startsWith("http://") ? "http:" : "https:";
    const url = new URL(domain ? `${protocol}//${domain}` : base || "");
    if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) return;
    return url.origin + "/";
  } catch {
    return;
  }
}
