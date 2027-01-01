import { parseEnv } from "node:util";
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
web_search = "disabled"

[model_providers.tokenswitch]
name = "TokenSwitch"
wire_api = "responses"
env_key = "TOKENSWITCH_API_KEY"
base_url = "https://demo.example/v1"
model_catalog_url = "https://demo.example/v1/models"`;

for (const windows of [false, true]) {
  const system = windows ? "PowerShell" : "macOS/Linux";
  const prefix = windows ? "$env:" : "export ";
  const path = (name: string) => windows ? "%USERPROFILE%\\" + name.replaceAll("/", "\\") : "~/" + name;
  const apps = ["claude", "codex", "gemini"] as const;
  it.each(apps)(`renders saved %s files and launch step on ${system}`, (app) => {
    const result = configuration(info, snippet(app), { bundle: bundle(app), windows, key: "example" });
    const files = {
      claude: [{
        target: "settings", path: path(".claude/settings.json"), needsKey: true,
        content: JSON.stringify({ env: {
          ANTHROPIC_BASE_URL: url, ANTHROPIC_AUTH_TOKEN: "example",
          ANTHROPIC_MODEL: "demo", ANTHROPIC_DEFAULT_HAIKU_MODEL: "demo",
          ANTHROPIC_DEFAULT_OPUS_MODEL: "demo", ANTHROPIC_DEFAULT_SONNET_MODEL: "demo",
          ANTHROPIC_DEFAULT_FABLE_MODEL: "demo",
        } }, null, 2),
      }],
      codex: [
        { target: "toml", path: path(".codex/config.toml"), needsKey: false, content: toml },
        { target: "env", path: path(".codex/.env"), needsKey: true, content: "TOKENSWITCH_API_KEY='example'" },
      ],
      gemini: [
        {
          target: "settings", path: path(".gemini/settings.json"), needsKey: false,
          content: JSON.stringify({ security: { auth: { selectedType: "gemini-api-key" } } }, null, 2),
        },
        {
          target: "env", path: path(".gemini/.env"), needsKey: true,
          content: "GOOGLE_GEMINI_BASE_URL='https://demo.example'\nGEMINI_API_KEY='example'\nGEMINI_MODEL='demo'",
        },
      ],
    };
    expect(result.steps).toEqual([...files[app], { target: "shell", content: app, needsKey: false }]);
  });

  it.each(apps)(`renders only the one-time %s command on ${system}`, (app) => {
    const result = configuration(info, snippet(app), { bundle: bundle(app), windows, once: true, key: "example" });
    const script = {
      claude: `${prefix}ANTHROPIC_BASE_URL='https://demo.example'
${prefix}ANTHROPIC_AUTH_TOKEN='example'
${prefix}ANTHROPIC_MODEL='demo'
${prefix}ANTHROPIC_DEFAULT_HAIKU_MODEL='demo'
${prefix}ANTHROPIC_DEFAULT_OPUS_MODEL='demo'
${prefix}ANTHROPIC_DEFAULT_SONNET_MODEL='demo'
${prefix}ANTHROPIC_DEFAULT_FABLE_MODEL='demo'
claude`,
      codex: `${prefix}TOKENSWITCH_ONCE_KEY='example'
codex -c 'model_provider=tokenswitch' -c 'web_search=disabled' -c 'model_providers.tokenswitch.name=TokenSwitch' -c 'model_providers.tokenswitch.wire_api=responses' -c 'model_providers.tokenswitch.env_key=TOKENSWITCH_ONCE_KEY' -c 'model_providers.tokenswitch.base_url=https://demo.example/v1' -c 'model_providers.tokenswitch.model_catalog_url=https://demo.example/v1/models' -c 'model=demo'`,
      gemini: `${prefix}GOOGLE_GEMINI_BASE_URL='https://demo.example'
${prefix}GEMINI_API_KEY='example'
gemini -m 'demo'`,
    };
    expect(result.steps).toEqual([
      { target: "shell", content: script[app], needsKey: true },
    ]);
    expect(result.curl).toBe(`${windows ? "curl.exe" : "curl"} -fsS 'https://demo.example/v1/models' -H 'Authorization: Bearer example'`);
  });

  it.each(apps)(`round-trips special characters in %s files and quotes the command on ${system}`, (app) => {
    const raw = "a'b \\path $x `#";
    const escaped = windows ? "a''b \\path $x `#" : "a'\\''b \\path $x `#";
    const options = { windows, key: raw, bundle: bundle(app, undefined, raw) };
    const source = { ...snippet(app), env: { APP_BASE_URL: url + "/" + raw } };
    const saved = configuration(info, source, options).steps;
    if (app === "claude") {
      expect(JSON.parse(saved[0].content).env).toEqual({
        ANTHROPIC_BASE_URL: url + "/" + raw, ANTHROPIC_AUTH_TOKEN: raw,
        ANTHROPIC_MODEL: raw, ANTHROPIC_DEFAULT_HAIKU_MODEL: raw,
        ANTHROPIC_DEFAULT_OPUS_MODEL: raw, ANTHROPIC_DEFAULT_SONNET_MODEL: raw,
        ANTHROPIC_DEFAULT_FABLE_MODEL: raw,
      });
    } else {
      expect(parseEnv(saved[1].content)).toEqual(app === "codex" ? { TOKENSWITCH_API_KEY: raw } : {
        GOOGLE_GEMINI_BASE_URL: url + "/" + raw, GEMINI_API_KEY: raw, GEMINI_MODEL: raw,
      });
    }
    const command = configuration(info, source, { ...options, once: true }).steps[0].content;
    expect(command).toContain(`='${escaped}'`);
    expect(command).toContain(`${url}/${escaped}'`);
    expect(command).toContain(app === "codex" ? `-c 'model=${escaped}'` :
      app === "claude" ? `ANTHROPIC_MODEL='${escaped}'` : `gemini -m '${escaped}'`);
  });

  it.each(["123", "false"])(`passes the Codex model %s as a TOML string on ${system}`, (model) => {
    const view = bundle("codex", undefined, model);
    const command = configuration(info, snippet("codex"), { windows, bundle: view, once: true }).steps[0].content;
    const quote = windows ? "''" : "'\\''";
    expect(command).toContain(`-c 'model=${quote}${model}${quote}'`);
  });

  it(`quotes keys, addresses and models on ${system} with legacy Gemini input`, () => {
    const raw = "a'b $` c";
    const escaped = windows ? "a''b $` c" : "a'\\''b $` c";
    const legacy = { ...snippet("gemini"), env: { GEMINI_BASE_URL: url + "/" + raw } };
    const result = configuration(info, legacy, { windows, once: true, key: raw, bundle: bundle("gemini", undefined, raw) });
    expect(result.steps[0].content).toBe(
      `${prefix}GOOGLE_GEMINI_BASE_URL='${url}/${escaped}'\n${prefix}GEMINI_API_KEY='${escaped}'\ngemini -m '${escaped}'`,
    );
    expect(result.curl).toContain(`-H 'Authorization: Bearer ${escaped}'`);
  });
}

it.each([
  ["family.custom_http", "relay-model", true],
  ["family.custom_http", "claude-only", true],
  ["family.custom_http", "claude-opus-5-6", false],
  ["family.custom_http", "claude-haiku-4-5-20251001", false],
  ["family.custom_http", "claude-sonnet-4-6[1m]", false],
  ["family.custom_http", "claude-3-5-sonnet-20241022", false],
  ["family.custom_http", "claude-fable-5", false],
  ["family.custom_http", "anthropic/claude-sonnet-5-5", true],
  ["family.custom_http", "anthropic/claude-sonnet-5.5", true],
  ["family.custom_http", "claude-opus-4.8", true],
  ["family.openrouter", "anthropic/claude-sonnet-5.5", false],
  ["family.openrouter", "anthropic/claude-opus-5.5:free", false],
  ["family.openrouter", "openai/gpt-5.6-luna", true],
  ["family.github_copilot", "claude-opus-4.8", false],
  ["family.kiro_oauth", "claude-sonnet-4.6", false],
  ["family.amazon_q_oauth", "claude-sonnet-4.6", false],
  ["family.claude_oauth", "anthropic/claude-opus-5.6[1m]", false],
  ["family.claude_oauth", "anthropic/claude-opus-5.5", true],
] as const)("sets Claude aliases for %s / %s only when needed", (familyId, model, pin) => {
  const options = { bundle: { ...bundle("claude"), familyId }, model };
  const config = configuration(info, snippet("claude"), options);
  const env = JSON.parse(config.steps[0].content).env;
  expect(env.ANTHROPIC_MODEL).toBe(model);
  expect(env.ANTHROPIC_DEFAULT_HAIKU_MODEL).toBe(model);
  const command = configuration(info, snippet("claude"), { ...options, once: true }).steps[0].content;
  for (const tier of ["OPUS", "SONNET", "FABLE"]) {
    const name = "ANTHROPIC_DEFAULT_" + tier + "_MODEL";
    expect(env[name]).toBe(pin ? model : undefined);
    expect(command.includes(name)).toBe(pin);
  }
  expect(config.pinClaudeAliases).toBe(pin);
});

it.each(["allowlist", "denylist"] as const)("applies the Claude %s before inferring aliases", mode => {
  const model = "claude-opus-5-6";
  const requestFilter = { mode, models: mode === "allowlist" ? [model] : ["other"] };
  const view = bundle("claude", { mode: "passthrough", requestFilter }, model);
  const config = configuration(info, snippet("claude"), { bundle: { ...view, familyId: "family.openrouter" } });
  expect(JSON.parse(config.steps[0].content).env.ANTHROPIC_DEFAULT_SONNET_MODEL)
    .toBe(mode === "allowlist" ? model : undefined);
  expect(config.pinClaudeAliases).toBe(mode === "allowlist");
});

it.each([false, true])("keeps tool defaults, fixed models and saved Zen settings unchanged (once=%s)", once => {
  const fixed = bundle("claude", { mode: "single", upstreamModel: "fixed" });
  for (const options of [{ bundle: fixed, model: "ignored" }, { bundle: bundle("claude"), model: "" }]) {
    const config = configuration(info, snippet("claude"), { ...options, once });
    expect(config.steps[0].content).not.toContain("_MODEL");
    expect(config.pinClaudeAliases).toBe(false);
  }
  const zen = { ...bundle("claude"), familyId: "family.opencode_zen" };
  const config = configuration(info, snippet("claude"), { bundle: zen, once });
  expect(config.steps[0].content).toContain("ANTHROPIC_DEFAULT_HAIKU_MODEL");
  expect(config.steps[0].content).not.toMatch(/DEFAULT_(OPUS|SONNET|FABLE)_MODEL/);
  expect(config.pinClaudeAliases).toBe(false);
});

it("omits model overrides for single and native passthrough only on the matching app", () => {
  const single = bundle("codex", { mode: "single", upstreamModel: "fixed" });
  expect(configuration(info, snippet("codex"), { bundle: single }).steps[0].content).toBe(toml.slice(toml.indexOf("model_provider")));
  for (const [app, familyId] of [["claude", "family.claude_oauth"], ["codex", "family.openai_oauth"], ["gemini", "family.gemini_api_key"]] as const) {
    for (const once of [false, true]) {
      const result = configuration(info, snippet(app), { bundle: { ...bundle(app), familyId }, once });
      expect(result.steps.map((step) => step.content).join("\n")).not.toMatch(/model ?=|ANTHROPIC_MODEL|GEMINI_MODEL| -m |'demo'/);
      expect(result.modelHint).toBeFalsy();
    }
  }
  const other = { ...bundle("claude"), familyId: "family.openai_oauth" };
  expect(configuration(info, snippet("claude"), { bundle: other }).steps[0].content).toContain('"ANTHROPIC_MODEL": "demo"');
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
    expect(parseEnv(configuration(info, snippet("gemini"), { bundle: view }).steps[1].content).GEMINI_MODEL).toBe(expected);
    expect(configuration(info, snippet("gemini"), { bundle: view, once: true }).steps[0].content).toMatch(`gemini -m '${expected}'`);
  }
});

it("uses only saved passthrough models for this app and hints when absent", () => {
  const view = { ...bundle("gemini"), surfaceTestModels: {}, testModel: "saved", testApp: "codex" as App };
  const result = configuration(info, snippet("gemini"), { bundle: view, once: true });
  expect(result.modelHint).toBe(true);
  expect(result.steps[0].content.endsWith("\ngemini")).toBe(true);
  view.testApp = "gemini";
  expect(configuration(info, snippet("gemini"), { bundle: view, once: true }).steps[0].content).toContain("gemini -m 'saved'");
});

for (const windows of [false, true]) {
  it.each(["claude", "codex", "gemini"] as const)("writes an explicit %s model to files and one-time commands (windows=" + windows + ")", (app) => {
    const model = `["org/a'b:v2"]`;
    const options = { windows, bundle: bundle(app), model };
    const saved = configuration(info, snippet(app), options).steps;
    const script = configuration(info, snippet(app), { ...options, once: true }).steps[0].content;
    const escaped = windows ? `["org/a''b:v2"]` : `["org/a'\\''b:v2"]`;
    if (app === "claude") {
      const env = JSON.parse(saved[0].content).env;
      for (const name of ["ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_FABLE_MODEL"]) {
        expect(env[name]).toBe(model);
        expect(script).toContain((windows ? "$env:" : "export ") + name + "='" + escaped + "'");
      }
    } else if (app === "codex") {
      expect(saved[0].content).toBe(toml.replace('"demo"', JSON.stringify(model)));
      expect(script).toContain("-c 'model=" + JSON.stringify(model).replace("'", windows ? "''" : "'\\''") + "'");
    } else {
      expect(parseEnv(saved[1].content).GEMINI_MODEL).toBe(model);
      expect(script).toContain("gemini -m '" + escaped + "'");
    }
    for (const once of [true, false]) {
      const reset = configuration(info, snippet(app), { ...options, once, model: "" });
      expect(reset.steps).toEqual(configuration(info, snippet(app), { windows, once }).steps);
    }
  });
}

it("limits overrides to allowed request IDs, including when clearing the input", () => {
  const setup = (policy: ProviderRuntimePlan["modelPolicy"], model: string) =>
    configuration(info, snippet("codex"), { bundle: bundle("codex", policy), model });
  const allow: ProviderRuntimePlan["modelPolicy"] = { mode: "passthrough", requestFilter: { mode: "allowlist", models: ["first", "second"] } } as const;
  const deny: ProviderRuntimePlan["modelPolicy"] = { mode: "passthrough", requestFilter: { mode: "denylist", models: ["demo"] } } as const;
  expect(setup(allow, " second ").steps[0].content).toContain('model = "second"');
  for (const id of ["", "Second"]) {
    expect(setup(allow, id).invalidModel).toBe(true);
    expect(setup(allow, id).steps[0].content).toContain('model = "first"');
  }
  expect(setup(deny, "demo").invalidModel).toBe(true);
  expect(setup(deny, "demo").steps[0].content).not.toContain("model = ");
  expect(setup(deny, "Demo").steps[0].content).toContain('model = "Demo"');
  expect(setup({ mode: "single", upstreamModel: "fixed" }, "other").steps[0].content).not.toContain("model = ");
});
