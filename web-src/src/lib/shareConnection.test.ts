import { expect, it } from "vitest";
import type { ProviderBundleView, ProviderRuntimePlan } from "./api/providers";
import { configuration, type App, type Snippet } from "./shareConnection";

const url = "https://demo.example";
const info = { tunnelUrl: url, shareId: "id", subdomain: "demo", routerDomain: "example", note: "", snippets: [] };
function snippet(app: App): Snippet {
  const env = {
    claude: { ANTHROPIC_BASE_URL: url },
    codex: { OPENAI_BASE_URL: url + "/v1" },
    gemini: { GOOGLE_GEMINI_BASE_URL: url },
  };
  return { app, title: app, env: env[app] };
}

function bundle(app: App, modelPolicy: ProviderRuntimePlan["modelPolicy"] = { mode: "passthrough" }, testModel = "demo") {
  return {
    familyId: "family.custom_http",
    surfaces: { [app]: { runtime: { modelPolicy, testModel } } },
    surfaceTestModels: { [app]: testModel },
  } as unknown as ProviderBundleView;
}

const toml = `model = "demo"
model_provider = "tokenswitch"

[model_providers.tokenswitch]
name = "TokenSwitch"
wire_api = "responses"
env_key = "TOKENSWITCH_API_KEY"
base_url = "https://demo.example/v1"
model_catalog_url = "https://demo.example/v1/models"`;

for (const windows of [false, true]) {
  const system = windows ? "PowerShell" : "macOS/Linux";
  const prefix = windows ? "$env:" : "export ";
  it.each(["claude", "codex", "gemini"] as const)(`renders exact %s steps on ${system}`, (app) => {
    const result = configuration(info, snippet(app), { bundle: bundle(app), windows, key: "example" });
    const script = {
      claude: `${prefix}ANTHROPIC_BASE_URL='https://demo.example'
${prefix}ANTHROPIC_AUTH_TOKEN='example'
${prefix}ANTHROPIC_MODEL='demo'
${prefix}ANTHROPIC_DEFAULT_HAIKU_MODEL='demo'
claude`,
      codex: `${prefix}TOKENSWITCH_API_KEY='example'
codex`,
      gemini: `${prefix}GOOGLE_GEMINI_BASE_URL='https://demo.example'
${prefix}GEMINI_API_KEY='example'
gemini -m 'demo'`,
    };
    expect(result.steps).toEqual([
      ...(app === "codex" ? [{ target: "toml", content: toml }] : []),
      { target: "shell", content: script[app] },
    ]);
    expect(result.curl).toBe(`${windows ? "curl.exe" : "curl"} -fsS 'https://demo.example/v1/models' -H 'Authorization: Bearer example'`);
  });

  it(`quotes keys, addresses and models on ${system} with legacy Gemini input`, () => {
    const raw = "a'b $` c";
    const escaped = windows ? "a''b $` c" : "a'\\''b $` c";
    const legacy = { ...snippet("gemini"), env: { GEMINI_BASE_URL: url + "/" + raw } };
    const result = configuration(info, legacy, { windows, key: raw, bundle: bundle("gemini", undefined, raw) });
    expect(result.steps[0].content).toBe(
      `${prefix}GOOGLE_GEMINI_BASE_URL='${url}/${escaped}'\n${prefix}GEMINI_API_KEY='${escaped}'\ngemini -m '${escaped}'`,
    );
    expect(result.curl).toContain(`-H 'Authorization: Bearer ${escaped}'`);
  });
}

it("omits model overrides for single and native passthrough only on the matching app", () => {
  const single = bundle("codex", { mode: "single", upstreamModel: "fixed" });
  expect(configuration(info, snippet("codex"), { bundle: single }).steps[0].content).toBe(toml.slice(toml.indexOf("model_provider")));
  for (const [app, familyId] of [["claude", "family.claude_oauth"], ["codex", "family.openai_oauth"], ["gemini", "family.gemini_api_key"]] as const) {
    const result = configuration(info, snippet(app), { bundle: { ...bundle(app), familyId } });
    expect(JSON.stringify(result.steps)).not.toContain("model = ");
    expect(result.steps.at(-1)?.content).not.toContain("'demo'");
    expect(result.modelHint).toBeFalsy();
  }
  const other = { ...bundle("claude"), familyId: "family.openai_oauth" };
  expect(configuration(info, snippet("claude"), { bundle: other }).steps[0].content).toContain("ANTHROPIC_MODEL='demo'");
});

it("never recommends automatic Copilot, Kiro or OpenRouter probe models", () => {
  for (const [app, familyId, probe] of [
    ["claude", "family.openrouter", "anthropic/claude-haiku-4.5"],
    ["codex", "family.openrouter", "openai/gpt-5.6-luna"],
    ["claude", "family.kiro_oauth", "claude-haiku-4.5"],
    ["claude", "family.github_copilot", "claude-haiku-4.5"],
    ["codex", "family.github_copilot", "gpt-5-mini"],
  ] as const) {
    const setup = (model: string, policy?: ProviderRuntimePlan["modelPolicy"]) =>
      configuration(info, snippet(app), { bundle: { ...bundle(app, policy, model), familyId } });
    expect(JSON.stringify(setup(probe).steps)).not.toContain(probe);
    expect(setup(probe).modelHint).toBe(true);
    expect(JSON.stringify(setup("chosen").steps)).toContain("chosen");
    const listed = setup(probe, { mode: "passthrough", requestFilter: { mode: "allowlist", models: ["first", probe] } });
    expect(JSON.stringify(listed.steps)).toContain("first");
    expect(JSON.stringify(listed.steps)).not.toContain(probe);
  }
  const fixed = bundle("codex", { mode: "single", upstreamModel: "claude-sonnet-4-8" });
  const codex = configuration(info, snippet("codex"), { bundle: { ...fixed, familyId: "family.kiro_oauth" } });
  expect(codex.steps[0].content).not.toContain("model = ");
  expect(codex.modelHint).toBeFalsy();
});

it("prefers an allowed test model and falls back to the first allowed model", () => {
  const policy: ProviderRuntimePlan["modelPolicy"] = { mode: "passthrough", requestFilter: { mode: "allowlist", models: ["first", "second"] } };
  for (const [test, expected] of [["second", "second"], ["missing", "first"]]) {
    const view = bundle("gemini", policy, test);
    expect(configuration(info, snippet("gemini"), { bundle: view }).steps[0].content).toMatch(`gemini -m '${expected}'`);
  }
});

it("uses only saved passthrough models for this app and hints when absent", () => {
  const view = { ...bundle("gemini"), surfaceTestModels: {}, testModel: "saved", testApp: "codex" as App };
  const result = configuration(info, snippet("gemini"), { bundle: view });
  expect(result.modelHint).toBe(true);
  expect(result.steps[0].content.endsWith("\ngemini")).toBe(true);
  view.testApp = "gemini";
  expect(configuration(info, snippet("gemini"), { bundle: view }).steps[0].content).toContain("gemini -m 'saved'");
});
