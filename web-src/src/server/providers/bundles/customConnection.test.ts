import { describe, expect, it } from "vitest";
import { familyById } from "@/server/providerRegistry";
import type { ProviderDraftSurfaceCheck } from "@/lib/api/providers";
import {
  bundleValidationIssues,
  createProviderBundleDraft,
  editProviderBundleDraft,
  toProviderBundleWriteDraft,
  type ProviderBundleEditorDraft,
} from "./bundleDraft";
import { providerDraftFingerprint } from "./bundleSave";
import {
  followedEndpoint,
  interfaceConflict,
  requestUrlPreview,
  setInterfaceEnabled,
  setInterfaceFollows,
  sharedCarrier,
  unifyInterfaces,
  updateInterface,
  updateSharedConnection,
} from "./customConnection";
import { checkableDraft, checkModel, checkVerdict, unlistedModels } from "./useDraftCheck";

const create = () => createProviderBundleDraft(familyById("family.custom_http")!);
const connect = (draft = create(), endpoint = "https://relay.example/v1", value = "sk-one") =>
  updateSharedConnection(draft, { endpoint, secret: { configured: false, value, clear: false } });
const surface = (draft: ProviderBundleEditorDraft, app: string) => draft.surfaces.find((s) => s.app === app)!;

/** The saved form of a draft, as the Server would return it. */
function saved(draft: ProviderBundleEditorDraft) {
  const write = toProviderBundleWriteDraft(draft);
  return editProviderBundleDraft({
    ...write,
    revision: 1,
    credentialConfigured: true,
    credentialSlots: [],
    supportedApps: ["claude", "codex", "gemini"],
    enabledApps: write.surfaces.filter((s) => s.enabled).map((s) => s.app),
    transport: {},
    surfaces: Object.fromEntries(write.surfaces.map((s) => {
      const key = { claude: "ANTHROPIC_BASE_URL", codex: "OPENAI_BASE_URL", gemini: "GOOGLE_GEMINI_BASE_URL" }[s.app];
      return [s.app, {
        app: s.app, profileId: surface(draft, s.app).profileId, revision: 1, providerType: "custom", providerTypeId: "custom",
        provider: { id: draft.id, name: draft.name, settingsConfig: { env: { [key]: s.endpoint ?? "" } } },
        customBinding: s.customBinding, identity: { status: "bound" },
        credentialConfigured: s.enabled, credentialSlots: s.enabled ? ["/settingsConfig/apiKey"] : [],
      }];
    })),
  } as unknown as Parameters<typeof editProviderBundleDraft>[0]);
}

describe("Custom shared connection", () => {
  it("writes one address and Key to every interface, all sent the same way", () => {
    const draft = connect();
    expect([...bundleValidationIssues(draft)]).toEqual([]);
    const write = toProviderBundleWriteDraft(draft);
    expect(write).not.toHaveProperty("shared");
    for (const item of write.surfaces) {
      expect(item).toMatchObject({
        enabled: true,
        endpoint: "https://relay.example/v1",
        customBinding: { authScheme: "bearer" },
        credentialPatches: { "/settingsConfig/apiKey": { action: "replace", value: "sk-one" } },
      });
      expect(item).not.toHaveProperty("follows");
      expect(item).not.toHaveProperty("protocolMode");
    }
    expect(sharedCarrier(draft)).toBe("Authorization: Bearer");
    expect(interfaceConflict(draft)).toBeUndefined();
  });

  it("returns a lone interface to its native protocol and authentication", () => {
    let draft = connect();
    for (const app of ["claude", "codex"] as const) draft = setInterfaceEnabled(draft, app, false);
    expect(surface(draft, "gemini").customBinding).toEqual({ upstreamProtocol: "gemini_native", authScheme: "api_key" });
    expect(surface(draft, "gemini").endpoint).toBe("https://relay.example");
    expect(surface(draft, "claude")).toMatchObject({ endpoint: "", secret: { value: "" } });
    draft = setInterfaceEnabled(draft, "claude", true);
    expect(surface(draft, "gemini").customBinding).toEqual({ upstreamProtocol: "open_ai_chat", authScheme: "bearer" });
    expect(surface(draft, "claude")).toMatchObject({ endpoint: "https://relay.example/v1", secret: { value: "sk-one" } });
  });

  it("reports one address and one Key problem for all interfaces that follow", () => {
    expect([...bundleValidationIssues(create())].map(({ code, field, surface: app }) => ({ code, field, app }))).toEqual([
      { code: "sharedEndpointInvalid", field: "endpoint", app: undefined },
      { code: "sharedCredentialRequired", field: "surfaceSecret", app: undefined },
    ]);
    const own = setInterfaceFollows(connect(), "codex", false);
    const blank = { ...own, surfaces: own.surfaces.map((s) => s.app === "codex" ? { ...s, endpoint: "", secret: { ...s.secret, value: "" } } : s) };
    expect([...bundleValidationIssues(blank)].map(({ code, surface: app }) => ({ code, app }))).toEqual([
      { code: "endpointInvalid", app: "codex" },
      { code: "surfaceCredentialRequired", app: "codex" },
    ]);
  });

  it("warns about interfaces that cannot share one address, and repairs the way the Key is sent", () => {
    const codex = surface(connect(), "codex");
    const mixed = updateInterface(connect(), {
      ...codex, authMode: "manual", customBinding: { ...codex.customBinding!, authScheme: "api_key" },
    });
    expect(interfaceConflict(mixed)).toBe("carrier");
    expect(sharedCarrier(mixed)).toBeUndefined();
    const fixed = unifyInterfaces(mixed);
    expect(interfaceConflict(fixed)).toBeUndefined();
    expect(sharedCarrier(fixed)).toBe("Authorization: Bearer");

    const elsewhere = setInterfaceFollows(connect(), "codex", false);
    expect(interfaceConflict(elsewhere)).toBeUndefined();
    expect(interfaceConflict(updateInterface(elsewhere, { ...surface(elsewhere, "codex"), endpoint: "https://other.example/v1" }))).toBe("service");
  });

  it("opens a saved Provider unchanged and keeps the stored Key out of the draft", () => {
    const draft = saved(connect());
    expect(draft.shared).toEqual({ endpoint: "https://relay.example/v1", secret: { configured: true, value: "", clear: false } });
    expect(draft.surfaces.every((s) => s.follows)).toBe(true);
    expect(toProviderBundleWriteDraft(draft).surfaces.map((s) => s.credentialPatches?.["/settingsConfig/apiKey"]?.action))
      .toEqual(["keep", "keep", "keep"]);
    // How a value was entered is not a change to save.
    expect(providerDraftFingerprint(setInterfaceFollows(draft, "codex", false))).toBe(providerDraftFingerprint(draft));
    const replaced = updateSharedConnection(draft, { secret: { configured: true, value: "sk-two", clear: false } });
    expect(replaced.surfaces.every((s) => s.secret.value === "sk-two" && s.endpoint === "https://relay.example/v1")).toBe(true);
    expect(providerDraftFingerprint(replaced)).not.toBe(providerDraftFingerprint(draft));
  });

  it("asks for the Key again when a new interface joins a saved Provider", () => {
    const draft = saved(setInterfaceEnabled(connect(), "gemini", false));
    const joined = setInterfaceEnabled(draft, "gemini", true);
    expect(surface(joined, "claude")).toEqual(surface(draft, "claude"));
    expect([...bundleValidationIssues(joined)].map((issue) => issue.code)).toEqual(["sharedCredentialReenter"]);
    const typed = updateSharedConnection(joined, { secret: { configured: true, value: "sk-one", clear: false } });
    expect([...bundleValidationIssues(typed)]).toEqual([]);
  });

  it("previews the URL each protocol will call", () => {
    for (const base of ["https://relay.example", "https://relay.example/", "https://relay.example/v1"]) {
      expect(requestUrlPreview(base, "anthropic_messages")).toBe("https://relay.example/v1/messages");
      expect(requestUrlPreview(base, "open_ai_responses")).toBe("https://relay.example/v1/responses");
    }
    expect(requestUrlPreview("not a url", "open_ai_chat")).toBe("");
    expect(followedEndpoint("https://relay.example/v1", "gemini_native")).toBe("https://relay.example");
  });
});

describe("Draft check", () => {
  const result = (patch: Partial<ProviderDraftSurfaceCheck>): ProviderDraftSurfaceCheck => ({
    app: "codex", outcome: "success", upstreamChecked: true, latencyMs: 5, models: [], ...patch,
  });

  it("does not blame a connection that merely has no model list", () => {
    expect(checkVerdict(result({}), "models")).toBe("ok");
    expect(checkVerdict(result({ upstreamChecked: false }), "models")).toBe("unknown");
    expect(checkVerdict(result({ outcome: "unsupported", upstreamChecked: false }), "models")).toBe("unknown");
    expect(checkVerdict(result({ outcome: "upstream", statusCode: 404 }), "models")).toBe("unknown");
    expect(checkVerdict(result({ outcome: "upstream", statusCode: 404 }), "request")).toBe("failed");
    expect(checkVerdict(result({ outcome: "auth", statusCode: 401 }), "models")).toBe("failed");
  });

  it("tests the model that will be used and names a fixed one the upstream lacks", () => {
    const fixed = { ...connect(), modelPolicyScope: "global" as const, modelPolicy: "single" as const, upstreamModel: "vendor-large@high" };
    const listed = (ids: string[]) => [result({ models: ids.map((id) => ({ id, upstreamModel: id })) })];
    expect(checkModel(fixed, "codex", ["other"])).toBe("vendor-large@high");
    expect(unlistedModels(fixed, listed(["other"]))).toEqual(["vendor-large@high"]);
    expect(unlistedModels(fixed, listed(["vendor-large"]))).toEqual([]);
    expect(unlistedModels(fixed, listed([]))).toEqual([]);
    const open = { ...fixed, modelPolicy: "passthrough" as const };
    expect(checkModel(open, "codex", ["text-embedding-3", "chat-pro"])).toBe("chat-pro");
    expect(unlistedModels(open, listed(["other"]))).toEqual([]);
  });

  it("is not blocked by settings the check does not use", () => {
    const draft = { ...connect(), name: "", modelPolicyScope: "global" as const, modelPolicy: "single" as const, upstreamModel: "" };
    draft.transport = { ...draft.transport, timeoutSeconds: "nonsense" };
    const write = toProviderBundleWriteDraft(checkableDraft(draft));
    expect(write.name).toBeTruthy();
    expect(write.upstreamModel).toBeTruthy();
    expect(write.transport?.timeoutMs).toBeUndefined();
  });
});
