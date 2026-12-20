import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const script = fileURLToPath(new URL("../smoke/grok-oauth-real.mjs", import.meta.url));

async function run(t, scenario = "normal") {
  const model = "grok-4.6";
  const token = "router-local-fixture";
  const turns = [];
  const server = createServer(async (req, res) => {
    assert.equal(req.headers.authorization, "Bearer " + token);
    function json(value) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(value));
    }
    if (req.url.startsWith("/v1/models?")) {
      assert.match(req.headers["user-agent"], /^grok-shell\//);
      return json({ object: "list", data: [{ id: model, model, name: model, api_backend: "responses", supported_in_api: true }] });
    }
    if (req.url === "/v1/models") {
      return json({ object: "list", data: [{ id: model, object: "model" }], source: "upstream", stale: false, fetchedAtMs: Date.now() });
    }
    const parts = [];
    for await (const chunk of req) parts.push(chunk);
    const body = JSON.parse(Buffer.concat(parts));
    const message = (text) => ({ type: "message", role: "assistant", content: [{ type: "output_text", text }] });
    const response = { object: "response", id: "resp_probe", status: "completed", output: [message("ok")] };
    if (req.url === "/v1/chat/completions") {
      const chat = { id: "chat-probe", object: "chat.completion", created: 123, model,
        choices: [{ index: 0, message: { role: "assistant", content: "ok" }, finish_reason: "stop" }],
        usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 } };
      if (!body.stream) return json(chat);
      chat.object = "chat.completion.chunk";
      chat.choices[0].delta = chat.choices[0].message;
      delete chat.choices[0].message;
      res.writeHead(200, { "content-type": "text/event-stream" });
      return res.end("data: " + JSON.stringify(chat) + "\n\ndata: [DONE]\n\n");
    }
    assert.equal(req.url, "/v1/responses");
    if (body.stream) {
      res.writeHead(200, { "content-type": "text/event-stream" });
      if (scenario === "empty") {
        response.output = [];
        res.write('data: {"type":"response.output_item.added","item":{"type":"message","content":[]}}\n\n');
      }
      res.write("data: " + JSON.stringify({ type: "response.completed", response }) + "\n\n");
      setTimeout(() => res.end(scenario === "late"
        ? 'data: {"type":"response.failed","response":{"status":"failed"}}'
        : "data: [DONE]\n\n"), 40);
      return;
    }
    if (scenario === "in-band") response.error = { message: "private fixture" };
    if (body.tools) {
      turns.push([req.headers["x-grok-conv-id"], req.headers["x-grok-turn-idx"]]);
      if (body.tool_choice.type === "function") {
        response.output = [{ type: "function_call", name: "probe_value", arguments: "{}", call_id: "fixed" }];
      } else {
        assert.equal(body.tool_choice, "none");
        assert.equal(body.input.at(-1).call_id, "fixed");
        response.output = [message(body.input.at(-1).output)];
      }
    }
    json(response);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => server.close());
  return {
    turns,
    task: promisify(execFile)(process.execPath, [script], {
      timeout: 15000,
      env: {
        TOKENSWITCH_SHARE_URL: "http://127.0.0.1:" + server.address().port,
        ROUTER_API_TOKEN: token,
        TOKENSWITCH_GROK_MODEL: model,
        TOKENSWITCH_GROK_CLI_SMOKE: "1",
      },
    }),
  };
}

test("Grok normal probe can check the Shell catalog and two controlled turns", async (t) => {
  const { turns, task } = await run(t);
  const { stdout } = await task;
  assert.match(stdout, /Grok Shell catalog and two-turn/);
  assert.match(stdout, /live_pending/);
  assert.ok(turns[0][0]);
  assert.deepEqual(turns, [[turns[0][0], "1"], [turns[0][0], "2"]]);
});

test("Grok probe consumes through EOF and rejects a late unterminated error", async (t) => {
  const { turns, task } = await run(t, "late");
  await assert.rejects(task, (error) => error.stderr.includes("after response.completed"));
  assert.deepEqual(turns, []);
});

test("Grok probe stops before optional tool calls on empty output or a conflicting error", async (t) => {
  for (const [scenario, reason] of [["empty", "without business output"], ["in-band", "completed response contract"]]) {
    const { turns, task } = await run(t, scenario);
    await assert.rejects(task, (error) => error.stderr.includes(reason) && !error.stderr.includes("private fixture"));
    assert.deepEqual(turns, []);
  }
});
