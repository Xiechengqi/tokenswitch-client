import type { ProviderCustomBinding } from "@/lib/api/providers";
import {
  customAuthSchemesForProtocol,
  customPolicyForProfile,
  profileById,
  recommendedCustomAuth,
  type CoreProviderApp,
} from "@/server/providerRegistry";
import type { BundleSecretDraft, BundleSurfaceEditorDraft, ProviderBundleEditorDraft } from "./bundleDraft";

/**
 * A Custom Provider is filled in once. Each interface that follows the shared
 * connection holds its own concrete address and Key, so validation, checks and
 * saves always read the values that will really be sent.
 */
export interface SharedConnectionDraft {
  endpoint: string;
  secret: BundleSecretDraft;
}

type Protocol = ProviderCustomBinding["upstreamProtocol"];
const VERSION_SUFFIX: Record<string, string> = { gemini_native: "/v1beta" };
const versionSuffix = (protocol?: string) => VERSION_SUFFIX[protocol ?? ""] ?? "/v1";

function withoutTrailingSlash(value: string): string {
  return value.trim().replace(/\/+$/, "");
}

/** The service an address belongs to, without the version its protocol adds. */
export function serviceScope(endpoint: string, protocol?: string): string {
  const base = withoutTrailingSlash(endpoint);
  const suffix = versionSuffix(protocol);
  return base.endsWith(suffix) ? base.slice(0, -suffix.length) : base;
}

/** One address serves every protocol: drop a version that belongs to another. */
export function followedEndpoint(endpoint: string, protocol?: string): string {
  const value = endpoint.trim();
  const base = withoutTrailingSlash(value);
  const foreign = versionSuffix(protocol) === "/v1" ? "/v1beta" : "/v1";
  return base.endsWith(foreign) ? base.slice(0, -foreign.length) : value;
}

/** The URL a request will go to, mirroring the Server's own joining rules. */
export function requestUrlPreview(endpoint: string, protocol?: string): string {
  const base = withoutTrailingSlash(endpoint);
  if (!/^https?:\/\/[^/]/i.test(base)) return "";
  const openai =
    protocol === "open_ai_chat" ? "/chat/completions" : protocol === "open_ai_responses" ? "/responses" : "";
  if (openai && base.toLowerCase().endsWith("/openai")) return base + openai;
  const scope = serviceScope(base, protocol);
  if (protocol === "gemini_native") return scope + "/v1beta/models/…";
  return scope + "/v1" + (openai || "/messages");
}

function replaceSurface(
  draft: ProviderBundleEditorDraft,
  app: CoreProviderApp,
  update: (surface: BundleSurfaceEditorDraft) => BundleSurfaceEditorDraft,
): ProviderBundleEditorDraft {
  return {
    ...draft,
    surfaces: draft.surfaces.map((surface) => (surface.app === app ? update(surface) : surface)),
  };
}

function followShared(
  surface: BundleSurfaceEditorDraft,
  shared: SharedConnectionDraft,
): BundleSurfaceEditorDraft {
  const endpoint = shared.endpoint.trim()
    ? followedEndpoint(shared.endpoint, surface.customBinding?.upstreamProtocol)
    : "";
  return {
    ...surface,
    endpoint,
    secret: { ...surface.secret, value: shared.secret.value, clear: false },
  };
}

/**
 * All interfaces of one Provider are reached through one Share, which requires
 * the Key to be sent the same way everywhere. Interfaces the user has not
 * configured by hand therefore settle on Bearer as soon as there are two. The
 * native Gemini protocol has no Bearer form, so Gemini then goes through the
 * upstream's OpenAI Chat interface. Alone, each keeps its Registry default.
 */
export function alignCustomInterfaces(draft: ProviderBundleEditorDraft): ProviderBundleEditorDraft {
  const active = draft.surfaces.filter((surface) => surface.enabled).length;
  return {
    ...draft,
    surfaces: draft.surfaces.map((surface) => {
      const profile = profileById(surface.profileId);
      const policy = profile && customPolicyForProfile(profile);
      if (!profile || !policy || !surface.customBinding) return surface;
      // A saved, disabled interface keeps its binding until it is switched on.
      if (!surface.enabled && draft.expectedRevision !== undefined) return surface;
      const combined = active + (surface.enabled ? 0 : 1) > 1;
      let protocol: Protocol = surface.customBinding.upstreamProtocol;
      if (surface.protocolMode === "auto") {
        const preferred = policy.defaultProtocol as Protocol;
        protocol =
          combined && !customAuthSchemesForProtocol(profile, preferred).includes("bearer")
            ? "open_ai_chat"
            : preferred;
      }
      let authScheme: ProviderCustomBinding["authScheme"] = surface.customBinding.authScheme;
      if (surface.authMode === "recommended") {
        authScheme =
          combined && customAuthSchemesForProtocol(profile, protocol).includes("bearer")
            ? "bearer"
            : (recommendedCustomAuth(profile, protocol) ?? authScheme);
      }
      if (
        protocol === surface.customBinding.upstreamProtocol &&
        authScheme === surface.customBinding.authScheme
      )
        return surface;
      const next = { ...surface, customBinding: { upstreamProtocol: protocol, authScheme } };
      return next.follows &&
        next.enabled &&
        draft.shared &&
        protocol !== surface.customBinding.upstreamProtocol
        ? { ...next, endpoint: followedEndpoint(draft.shared.endpoint, protocol) }
        : next;
    }),
  };
}

export function updateSharedConnection(
  draft: ProviderBundleEditorDraft,
  patch: Partial<SharedConnectionDraft>,
): ProviderBundleEditorDraft {
  if (!draft.shared) return draft;
  const shared = { ...draft.shared, ...patch };
  return {
    ...draft,
    shared,
    surfaces: draft.surfaces.map((surface) => {
      if (!surface.follows || !surface.enabled) return surface;
      const next = followShared(surface, shared);
      // Replacing only the Key must not rewrite an address saved in another form.
      return patch.endpoint === undefined ? { ...next, endpoint: surface.endpoint } : next;
    }),
  };
}

export function setInterfaceEnabled(
  draft: ProviderBundleEditorDraft,
  app: CoreProviderApp,
  enabled: boolean,
): ProviderBundleEditorDraft {
  return alignCustomInterfaces(
    replaceSurface(draft, app, (surface) => {
      const next = { ...surface, enabled };
      if (!surface.follows || !draft.shared) return next;
      if (enabled) {
        const saved = surface.secret.configured && surface.endpoint;
        return saved && !draft.shared.secret.value ? next : followShared(next, draft.shared);
      }
      // An interface that was never saved leaves nothing behind when unticked.
      return surface.secret.configured
        ? next
        : { ...next, endpoint: "", secret: { ...surface.secret, value: "", clear: false } };
    }),
  );
}

export function setInterfaceFollows(
  draft: ProviderBundleEditorDraft,
  app: CoreProviderApp,
  follows: boolean,
): ProviderBundleEditorDraft {
  return replaceSurface(draft, app, (surface) => {
    const next = { ...surface, follows };
    return follows && draft.shared && surface.enabled ? followShared(next, draft.shared) : next;
  });
}

/** Applies a protocol, authentication or header edit made on one interface. */
export function updateInterface(
  draft: ProviderBundleEditorDraft,
  next: BundleSurfaceEditorDraft,
): ProviderBundleEditorDraft {
  return alignCustomInterfaces(
    replaceSurface(draft, next.app, (previous) =>
      next.follows &&
      next.enabled &&
      draft.shared?.endpoint.trim() &&
      previous.customBinding?.upstreamProtocol !== next.customBinding?.upstreamProtocol
        ? {
            ...next,
            endpoint: followedEndpoint(draft.shared.endpoint, next.customBinding?.upstreamProtocol),
          }
        : next,
    ),
  );
}

function carrier(surface: BundleSurfaceEditorDraft): string {
  const binding = surface.customBinding;
  const field = surface.driverOptions.apiKeyField?.trim().toLowerCase();
  switch (binding?.authScheme) {
    case "bearer":
      return "Authorization: Bearer";
    case "custom_header":
      return field || "x-api-key";
    case "query":
      return "?" + (surface.driverOptions.apiKeyField?.trim() || "key") + "=";
    default:
      return binding?.upstreamProtocol === "gemini_native" ? "x-goog-api-key" : "x-api-key";
  }
}

/** How the Key travels, when every enabled interface agrees. */
export function sharedCarrier(draft: ProviderBundleEditorDraft): string | undefined {
  const carriers = new Set(draft.surfaces.filter((s) => s.enabled).map(carrier));
  return carriers.size === 1 ? [...carriers][0] : undefined;
}

export type InterfaceConflict = "carrier" | "service";

/** Differences that keep the enabled interfaces from sharing one address. */
export function interfaceConflict(draft: ProviderBundleEditorDraft): InterfaceConflict | undefined {
  if (!draft.shared) return;
  const active = draft.surfaces.filter((surface) => surface.enabled);
  if (active.length < 2) return;
  const scopes = active
    .map((s) => serviceScope(s.endpoint, s.customBinding?.upstreamProtocol))
    .filter(Boolean);
  if (new Set(scopes).size > 1) return "service";
  if (new Set(active.map(carrier)).size > 1) return "carrier";
}

/** The one-click fix for a carrier conflict. */
export function unifyInterfaces(draft: ProviderBundleEditorDraft): ProviderBundleEditorDraft {
  return alignCustomInterfaces({
    ...draft,
    surfaces: draft.surfaces.map((surface) => {
      if (!surface.enabled) return surface;
      const profile = profileById(surface.profileId);
      const protocol = surface.customBinding?.upstreamProtocol;
      const bearer =
        profile && protocol && customAuthSchemesForProtocol(profile, protocol).includes("bearer");
      return {
        ...surface,
        authMode: "recommended",
        protocolMode: bearer ? surface.protocolMode : "auto",
        driverOptions: { ...surface.driverOptions, apiKeyField: undefined },
      };
    }),
  });
}

/** Starting point for a new Custom draft: everything follows one connection. */
export function startSharedConnection(draft: ProviderBundleEditorDraft): ProviderBundleEditorDraft {
  return alignCustomInterfaces({
    ...draft,
    shared: { endpoint: "", secret: { configured: false, value: "", clear: false } },
    surfaces: draft.surfaces.map((surface) => ({ ...surface, follows: true, protocolMode: "auto" })),
  });
}

/**
 * Reads the shared connection back from a saved Bundle without changing any
 * value. Interfaces of the same service follow; others keep their own address.
 */
export function readSharedConnection(draft: ProviderBundleEditorDraft): ProviderBundleEditorDraft {
  const source = draft.surfaces.find((surface) => surface.enabled) ?? draft.surfaces[0];
  if (!source) return draft;
  const scope = serviceScope(source.endpoint, source.customBinding?.upstreamProtocol);
  return {
    ...draft,
    shared: {
      endpoint: source.endpoint,
      secret: { configured: source.secret.configured, value: "", clear: false },
    },
    surfaces: draft.surfaces.map((surface) => {
      const untouched = !surface.enabled && !surface.endpoint.trim() && !surface.secret.configured;
      return {
        ...surface,
        follows:
          untouched || serviceScope(surface.endpoint, surface.customBinding?.upstreamProtocol) === scope,
        ...(untouched && !surface.headers.length
          ? { authMode: "recommended" as const, protocolMode: "auto" as const }
          : {}),
      };
    }),
  };
}
