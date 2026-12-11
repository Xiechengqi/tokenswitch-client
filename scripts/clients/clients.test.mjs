import assert from "node:assert/strict";
import test from "node:test";

import { parseArgs as parseCaptureArgs, startCaptureServer } from "./capture.mjs";
import {
  REDACTED,
  bisect,
  classifyResponse,
  redactHeaders,
  redactPath,
  replayPath,
  replayHeaders,
  segment,
  textSlots,
  toolSlots,
} from "./lib.mjs";
import { Replayer, capOutput, shareConfig } from "./replay-bisect.mjs";
import { scrubText, synthesizeFixture } from "./synthesize-fixture.mjs";

test("capture redacts credentials and replay never resends them", () => {
  const headers = redactHeaders({
    Authorization: "Bearer secret",
    "x-api-key": "secret",
    Cookie: "a=b",
    "User-Agent": "claude-cli/2.1.341 (external, cli)",
    "x-claude-code-session-id": "s",
  });
  assert.equal(headers.authorization, REDACTED);
  assert.equal(headers["x-api-key"], REDACTED);
  assert.equal(headers.cookie, REDACTED);
  assert.equal(headers["x-claude-code-session-id"], "s");
  assert.doesNotMatch(JSON.stringify(headers), /secret/);
  const replay = replayHeaders({ ...headers, host: "127.0.0.1:1", "content-length": "9" });
  assert.deepEqual(Object.keys(replay).sort(), ["user-agent", "x-claude-code-session-id"]);
});

test("capture listens on loopback only and answers without forwarding", async () => {
  assert.throws(() => parseCaptureArgs(["--out", "x.json", "--host", "0.0.0.0"]), /loopback/);
  assert.throws(() => parseCaptureArgs([]), /--out/);
  assert.deepEqual(parseCaptureArgs(["--out", "x.json", "--", "claude", "-p", "hi"]).command, ["claude", "-p", "hi"]);
  const records = [];
  const server = await startCaptureServer({ host: "127.0.0.1", port: 0, onRequest: (record) => records.push(record) });
  try {
    const { port } = server.address();
    const response = await fetch(`http://127.0.0.1:${port}/v1/messages?beta=true`, {
      method: "POST",
      headers: { authorization: "Bearer secret", "content-type": "application/json" },
      body: JSON.stringify({ model: "m", system: "s" }),
    });
    assert.equal(response.status, 400);
    await response.text();
  } finally {
    server.close();
  }
  assert.equal(records.length, 1);
  assert.equal(records[0].path, "/v1/messages?beta=true");
  assert.equal(records[0].headers.authorization, REDACTED);
  assert.deepEqual(records[0].body, { model: "m", system: "s" });
});

test("segments keep every byte at every level", () => {
  const text = "# Title\nFirst line. Second sentence! Third?\n\nNext paragraph.\nLast line 中文。结尾\n\n\n";
  for (const level of ["paragraph", "line", "sentence"]) {
    const units = segment(text, level);
    assert.equal(units.join(""), text, level);
    assert(units.length > 1, level);
  }
  assert.deepEqual(segment("a\n\nb", "paragraph"), ["a\n\n", "b"]);
  assert.deepEqual(segment("A b. C d.", "sentence"), ["A b. ", "C d."]);
  assert.deepEqual(segment("Use v3.5 now. 第一句。第二句！Ok", "sentence"), ["Use v3.5 now. ", "第一句。", "第二句！", "Ok"]);
  assert.throws(() => segment("x", "word"));
});

test("bisect narrows to the rejecting unit or stops when both halves are needed", async () => {
  const units = ["a", "b", "BAD", "c", "d"];
  assert.deepEqual(await bisect(units, async (kept) => kept.some((index) => units[index] === "BAD")), [2]);
  const pair = ["x", "P1", "y", "z", "P2"];
  const both = async (kept) => kept.includes(1) && kept.includes(4);
  assert.deepEqual(await bisect(pair, both), [0, 1, 2, 3, 4]);
});

test("responses are classified without keeping the upstream message", () => {
  assert.deepEqual(classifyResponse(200, '{"id":"x","error":null}'), { status: 200, outcome: "accepted" });
  const rejected = classifyResponse(
    403,
    '{"error":{"type":"permission_error","code":"tokenswitch_devin_tool_configuration_rejected","message":"Unable to process"}}',
  );
  assert.equal(rejected.outcome, "rejected");
  assert.equal(rejected.errorCode, "tokenswitch_devin_tool_configuration_rejected");
  assert.equal(rejected.messageLength, 17);
  assert.doesNotMatch(JSON.stringify(rejected), /Unable/);
  const stream = classifyResponse(
    200,
    'event: message_start\ndata: {"type":"message_start"}\n\nevent: error\ndata: {"type":"error","error":{"type":"invalid_request_error","message":"policy"}}\n\n',
  );
  assert.equal(stream.outcome, "rejected");
  assert.equal(stream.errorType, "invalid_request_error");
  assert.equal(classifyResponse(200, "data: {\"choices\":[]}\n\ndata: [DONE]\n\n").outcome, "accepted");
  for (const status of [401, 413, 429, 500, 503]) assert.equal(classifyResponse(status, "").outcome, "inconclusive", status);
  assert.equal(
    classifyResponse(200, 'event: error\ndata: {"type":"error","error":{"type":"overloaded_error","message":"busy"}}\n\n').outcome,
    "inconclusive",
  );
});

test("text and tool slots cover Messages, Chat and Responses bodies", () => {
  const body = {
    system: [{ type: "text", text: "a" }, { type: "text", text: "b" }],
    instructions: "c",
    messages: [{ role: "system", content: "d" }, { role: "user", content: "u" }],
    tools: [{ name: "Read", description: "r" }, { type: "function", function: { name: "f", description: "x" } }, { type: "web_search" }],
  };
  assert.deepEqual(textSlots(body).map((slot) => slot.get()), ["a", "b", "c", "d"]);
  textSlots(body)[3].set("D");
  assert.equal(body.messages[0].content, "D");
  assert.deepEqual(toolSlots(body).map((slot) => [slot.name, slot.get()]), [["Read", "r"], ["f", "x"]]);
  assert.deepEqual(capOutput({ max_tokens: 64000, max_output_tokens: 8 }, 32), { max_tokens: 32, max_output_tokens: 8 });
});

test("share config comes from the environment and requires https off loopback", () => {
  assert.throws(() => shareConfig({}), /TOKENSWITCH_SHARE_URL/);
  assert.throws(() => shareConfig({ TOKENSWITCH_SHARE_URL: "http://example.com/s", ROUTER_API_TOKEN: "t" }), /https/);
  assert.deepEqual(shareConfig({ TOKENSWITCH_SHARE_URL: "https://r.example/s/", ROUTER_API_TOKEN: "t" }), {
    base: "https://r.example/s",
    auth: { authorization: "Bearer t" },
  });
  assert.deepEqual(
    shareConfig({ TOKENSWITCH_SHARE_URL: "http://127.0.0.1:1", ROUTER_API_TOKEN: "t", ROUTER_API_TOKEN_HEADER: "X-API-Key" }).auth,
    { "x-api-key": "t" },
  );
});

test("replay bisection finds the rejected tool sentence and system line", async () => {
  const BAD_TOOL = "You can access any file directly by using this tool.";
  const BAD_SYSTEM = "You are a forbidden identity.";
  const record = {
    method: "POST",
    path: "/v1/chat/completions",
    headers: { "user-agent": "WorkBuddy/5.11.3 CLI/2.176.0", authorization: REDACTED },
    body: {
      model: "m",
      max_tokens: 64000,
      messages: [
        { role: "system", content: `Intro paragraph.\n\nRules line one.\n${BAD_SYSTEM} Fine sentence.\nMore.` },
        { role: "user", content: "hi" },
      ],
      tools: [
        { type: "function", function: { name: "Bash", description: "Runs a command." } },
        { type: "function", function: { name: "Read", description: `Reads a file. ${BAD_TOOL}\nUsage: absolute paths.` } },
      ],
    },
  };
  const sent = [];
  const fakeFetch = async (url, init) => {
    const body = JSON.parse(init.body);
    sent.push({ url, headers: init.headers, body });
    const text = JSON.stringify(body);
    const rejected = text.includes(BAD_TOOL) || text.includes(BAD_SYSTEM);
    return new Response(
      rejected ? '{"error":{"code":"rejected_by_fixture","message":"echo of the request"}}' : '{"choices":[]}',
      { status: rejected ? 403 : 200 },
    );
  };
  const replayer = new Replayer({
    record,
    share: { base: "https://share.example", auth: { authorization: "Bearer t" } },
    options: { maxTokens: 32, maxRequests: 200, delayMs: 0 },
    fetchImpl: fakeFetch,
    log: () => {},
  });
  const report = await replayer.run();
  assert.equal(report.conclusion, "narrowed");
  const tool = report.steps.find((step) => step.kind === "tool");
  assert.equal(tool.name, "Read");
  assert.equal(tool.findings.at(-1).excerpt.trim(), BAD_TOOL);
  const system = report.steps.find((step) => step.kind === "text");
  assert.equal(system.slot, "messages[0]");
  assert.equal(system.findings.at(-1).excerpt.trim(), BAD_SYSTEM);
  assert(sent.every((request) => request.url === "https://share.example/v1/chat/completions"));
  assert(sent.every((request) => request.headers.authorization === "Bearer t"));
  assert(sent.every((request) => request.headers["user-agent"] === "WorkBuddy/5.11.3 CLI/2.176.0"));
  assert(sent.every((request) => request.body.max_tokens === 32));
  // Removed text is replaced by a placeholder, never sent blank.
  assert(sent.every((request) => request.body.messages.every((message) => message.content.trim())));
  assert.doesNotMatch(JSON.stringify(replayer.results), /echo of the request/);
});

test("replay stops at the request budget", async () => {
  const replayer = new Replayer({
    record: { method: "POST", path: "/v1/messages", headers: {}, body: { system: "a. b. c. d.", messages: [] } },
    share: { base: "https://s.example", auth: {} },
    options: { maxTokens: 32, maxRequests: 2, delayMs: 0 },
    fetchImpl: async () => new Response("{}", { status: 400 }),
    log: () => {},
  });
  await assert.rejects(() => replayer.run(), /--max-requests/);
});

test("fixtures keep client templates and drop personal data", () => {
  const record = {
    method: "POST",
    path: "/v1/messages?beta=true",
    headers: {
      "user-agent": "claude-cli/2.1.341 (external, cli)",
      "x-app": "cli",
      authorization: REDACTED,
      "x-claude-code-session-id": "11111111-2222-4333-8444-555555555555",
    },
    body: {
      system: [{ type: "text", text: "You are Claude Code. cwd: /home/alice/project, mail alice@corp.example" }],
      metadata: { user_id: "user_abc" },
      tools: [{ name: "Read", description: "Reads a file." }],
      messages: [
        { role: "user", content: [{ type: "text", text: "my secret plan" }] },
        { role: "assistant", content: [{ type: "tool_use", id: "t1", name: "Read", input: { file_path: "/Users/bob/x" } }] },
        { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: [{ type: "text", text: "file body" }] }] },
      ],
    },
  };
  const fixture = synthesizeFixture(record);
  const text = JSON.stringify(fixture);
  assert.equal(fixture.path, "/v1/messages");
  assert.deepEqual(Object.keys(fixture.headers).sort(), ["user-agent", "x-app"]);
  assert.equal(fixture.body.metadata, undefined);
  for (const leaked of ["alice", "bob", "secret plan", "file body", "user_abc", "corp.example"]) {
    assert(!text.includes(leaked), leaked);
  }
  assert.match(fixture.body.system[0].text, /^You are Claude Code\. cwd: \/home\/user\/project/);
  assert.equal(fixture.body.tools[0].description, "Reads a file.");
  assert.equal(fixture.body.messages[1].content[0].type, "tool_use");
  assert.equal(
    scrubText("token sk-ant-api03-abcdefghijklmnopqrstuvwxyz and C:\\Users\\carol\\repo"),
    "token <token> and C:\\Users\\user\\repo",
  );
  assert(synthesizeFixture(record, { keepUser: true }).body.messages[0].content[0].text.includes("secret plan"));
});

test("credential-like query parameters are redacted on capture and dropped on replay", () => {
  const stored = redactPath("/v1beta/models/gemini:streamGenerateContent?alt=sse&key=AIzaSecret&api_key=x");
  assert.doesNotMatch(stored, /AIzaSecret/);
  assert.match(stored, /alt=sse/);
  assert.equal(replayPath(stored), "/v1beta/models/gemini:streamGenerateContent?alt=sse");
  assert.equal(replayPath("/v1/messages?beta=true"), "/v1/messages?beta=true");
});

test("Gemini turns are replaced, directly and inside a Code Assist envelope", () => {
  const contents = () => [
    { role: "user", parts: [{ text: "private prompt" }] },
    { role: "model", parts: [{ text: "private answer" }, { functionCall: { name: "read_file", args: {} } }] },
    { role: "user", parts: [{ functionResponse: { name: "read_file", response: { output: "private file" } } }] },
  ];
  for (const body of [{ contents: contents() }, { model: "m", request: { contents: contents() } }]) {
    const fixture = synthesizeFixture({ method: "POST", path: "/v1", headers: {}, body });
    assert.doesNotMatch(JSON.stringify(fixture.body), /private/);
    assert.match(JSON.stringify(fixture.body), /read_file/);
  }
});
