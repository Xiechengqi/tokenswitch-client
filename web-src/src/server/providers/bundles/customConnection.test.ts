import { describe, expect, it } from "vitest";
import { familyById } from "@/server/providerRegistry";
import type { ProviderDraftSurfaceCheck } from "@/lib/api/providers";
import {
  bundleValidationIssues,
  createProviderBundleDraft,
  editProviderBundleDraft,
  duplicateProviderBundleDraft,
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
import { checkableDraft, checkModel, checkVerdict, modelWarnings, withCheckedTestModels } from "./useDraftCheck";

const create = () => createProviderBundleDraft(familyById("family.custom_http")!);
const connect = (draft = create(), endpoint = "https://relay.example/v1", value = "sk-one") =>
  updateSharedConnection(draft, { endpoint, secret: { configured: false, value, clear: false } });
const surface = (draft: ProviderBundleEditorDraft, app: string) => draft.surfaces.find((s) => s.app === app)!;

/** The saved form of a draft, as the Server would return it. */
function savedView(draft: ProviderBundleEditorDraft) {
  const write = toProviderBundleWriteDraft(draft);
  return {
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
        provider: { id: draft.id, name: draft.name, settingsConfig: {
          env: { [key]: s.endpoint ?? "" },
          modelMapping: { mode: s.modelPolicy ?? write.modelPolicy, upstreamModel: s.upstreamModel ?? write.upstreamModel },
        } },
        customBinding: s.customBinding, identity: { status: "bound" },
        credentialConfigured: s.enabled, credentialSlots: s.enabled ? ["/settingsConfig/apiKey"] : [],
      }];
    })),
  } as unknown as Parameters<typeof editProviderBundleDraft>[0];
}

const saved = (draft: ProviderBundleEditorDraft) => editProviderBundleDraft(savedView(draft));

describe("Custom shared connection", () => {
  it("writes unrestricted shared passthrough for all three new Custom interfaces", () => {
    const draft = connect();
    const write = toProviderBundleWriteDraft(draft);
    expect(write.modelPolicyScope).toBe("global");
    expect(write.modelPolicy).toBe("passthrough");
    expect(write.surfaces.map((s) => s.app)).toEqual(["claude", "codex", "gemini"]);
    for (const item of [write, ...write.surfaces]) {
      expect(item.upstreamModel).toBeUndefined();
      expect(item.requestFilter).toBeUndefined();
    }
    for (const item of write.surfaces) {
      expect(item.enabled).toBe(true);
      expect(item.modelPolicy).toBeUndefined();
      expect(surface(draft, item.app)).toMatchObject({ modelPolicy: "passthrough", upstreamModel: "" });
    }
    expect(write.surfaceTestModels).toEqual({});
  });

  it("preserves saved fixed models on edit and copy", () => {
    const draft = connect();
    draft.modelPolicyScope = "per_app";
    for (const item of draft.surfaces) {
      item.modelPolicy = "single";
      item.upstreamModel = "saved-" + item.app;
    }
    const view = savedView(draft);
    for (const read of [editProviderBundleDraft, duplicateProviderBundleDraft]) {
      const write = toProviderBundleWriteDraft(read(view));
      expect(write.modelPolicyScope).toBe("per_app");
      for (const item of write.surfaces) {
        expect(item.modelPolicy).toBe("single");
        expect(item.upstreamModel).toBe("saved-" + item.app);
      }
    }
  });

  it("keeps saved OpenRouter fixed models on edit and copy", () => {
    const draft = createProviderBundleDraft(familyById("family.openrouter")!);
    for (const item of draft.surfaces) {
      item.modelPolicy = "single";
      item.upstreamModel = item.app === "codex" ? "gpt-5.4" : "anthropic/claude-sonnet-4.6";
    }
    const view = savedView(draft);
    for (const read of [editProviderBundleDraft, duplicateProviderBundleDraft]) {
      const write = toProviderBundleWriteDraft(read(view));
      expect(write.surfaces.map((s) => [s.app, s.modelPolicy, s.upstreamModel])).toEqual([
        ["claude", "single", "anthropic/claude-sonnet-4.6"], ["codex", "single", "gpt-5.4"],
      ]);
    }
  });

  it("keeps Bedrock, Kimi and official Claude creation defaults", () => {
    const write = (id: string) => toProviderBundleWriteDraft(createProviderBundleDraft(familyById("family." + id)!));
    for (const [id, model] of [
      ["aws_bedrock_api_key", "global.anthropic.claude-opus-4-8"],
      ["aws_bedrock_aksk", "global.anthropic.claude-opus-4-8"],
      ["kimi_code", "kimi-for-coding"],
      ["kimi_coding_api_key", undefined],
      ["claude_oauth", undefined],
    ] as const) {
      const draft = write(id);
      expect(draft, id).toMatchObject({
        modelPolicyScope: "global", modelPolicy: model ? "single" : "passthrough",
        upstreamModel: model, requestFilter: undefined, surfaceTestModels: {},
      });
    }
  });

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

  const directory = (...ids: string[]) => create().surfaces.map(({ app }) =>
    result({ app, models: ids.map((id) => ({ id, upstreamModel: id })) }));

  it("matches native client prefixes only on enabled interfaces with a live list", () => {
    const draft = connect();
    const missing = (...ids: string[]) => modelWarnings(draft, directory(...ids)).map((w) => w.app);
    expect(missing("relay-model")).toEqual(["claude", "codex", "gemini"]);
    expect(missing("claude-opus-5-6", "gpt-6.2-sol")).toEqual(["gemini"]);
    expect(missing("anthropic/claude-opus-5-6", "other", "GEMINI-pro")).toEqual(["claude", "codex"]);
    expect(missing("CLAUDE-opus", "O3", "Gemini-flash")).toEqual([]);
    expect(missing("CodexMax")).toEqual(["claude", "gemini"]);
    expect(missing()).toEqual([]);
    const [row] = directory("relay-model");
    expect(modelWarnings(draft, [{ ...row, upstreamChecked: false }])).toEqual([]);
    expect(modelWarnings(draft, [{ ...row, outcome: "auth" }])).toEqual([]);
    draft.surfaces[0].enabled = false;
    expect(missing("relay-model")).toEqual(["codex", "gemini"]);
  });

  it("writes checked probe alternatives only for missing defaults without manual overrides", () => {
    const draft = connect();
    const defaults = { claude: "claude-default", codex: "gpt-current@low", gemini: "gemini-default" };
    const write = (rows: ProviderDraftSurfaceCheck[]) =>
      toProviderBundleWriteDraft(withCheckedTestModels(draft, rows, defaults));
    expect(write([]).surfaceTestModels).toEqual({});
    expect(write(directory("claude-default", "gpt-current", "gemini-default")).surfaceTestModels).toEqual({});
    const rows = directory("embedding", "relay-model", "fixed");
    expect(write(rows).surfaceTestModels).toEqual({ claude: "relay-model", codex: "relay-model", gemini: "relay-model" });
    expect(write(rows.map((r) => ({ ...r, upstreamChecked: false }))).surfaceTestModels).toEqual({});
    expect(write(rows.map((r) => ({ ...r, outcome: "network" }))).surfaceTestModels).toEqual({});
    draft.surfaceTestModels.claude = "manual";
    draft.testModel = "manual-codex";
    draft.modelPolicy = "single";
    draft.upstreamModel = "fixed";
    expect(write(rows).surfaceTestModels).toEqual({ claude: "manual", gemini: "fixed" });
    expect(write(rows).testModel).toBe("manual-codex");
    expect(write(directory("other")).surfaceTestModels).toEqual({ claude: "manual" });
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
    expect(modelWarnings(fixed, listed(["other"]))).toEqual([{ app: "codex", fixed: "vendor-large@high" }]);
    expect(modelWarnings(fixed, listed(["vendor-large"]))).toEqual([]);
    expect(modelWarnings(fixed, listed([]))).toEqual([]);
    const open = { ...fixed, modelPolicy: "passthrough" as const };
    expect(checkModel(open, "codex", ["text-embedding-3", "chat-pro"])).toBe("chat-pro");
    expect(modelWarnings(open, listed(["gpt-custom"]))).toEqual([]);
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
