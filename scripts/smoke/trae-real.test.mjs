import { test } from "node:test";
import assert from "node:assert/strict";
import { runTraeMatrix } from "./trae-real.mjs";

function config() {
  return Object.fromEntries(["trae_solo", "trae_raw_chat", "trae_raw_chat_intl"].map((channel) =>
    [channel, { baseUrl: "https://example.invalid/" + channel, token: "private", model: "test" }]));
}
function live(inputs = config()) {
  return { RUN_REAL: "1", TOKENSWITCH_TRAE_ACCEPTANCE: JSON.stringify(inputs) };
}

test("Trae matrix preflights every channel before using a Share", async () => {
  let requests = 0;
  const send = () => requests++;
  assert.equal((await runTraeMatrix({}, send)).status, "blocked");
  assert.equal((await runTraeMatrix({ ...live(), RUN_REAL: "0" }, send)).status, "blocked");
  for (const value of ["http://example.invalid/", "https://user@example.invalid/", "https://example.invalid/?secret"]) {
    const inputs = config();
    inputs.trae_raw_chat_intl.baseUrl = value;
    await assert.rejects(runTraeMatrix(live(inputs), send));
  }
  assert.equal(requests, 0);
});

test("Trae matrix checks all client formats and two distinct tool results", async () => {
  let count = 0;
  const report = await runTraeMatrix(live(), async (url, init) => {
    const body = JSON.parse(init.body);
    const round = (count++ % 3) + 1;
    const name = "lookup_test_value";
    const id = "call" + round;
    const fn = { name, arguments: JSON.stringify({ turn: round }) };
    const active = round < 3;
    const last = body.messages?.at(-1);
    assert.equal(init.redirect, "error");
    assert.equal(Boolean(body.tools), active);
    let frames;
    if (url.endsWith("responses")) {
      if (round > 1) {
        assert.equal(body.previous_response_id, "r" + (round - 1));
        assert.equal(body.input[0].call_id, "call" + (round - 1));
      }
      const response = { id: "r" + round, status: "completed",
        output: active ? [{ type: "function_call", call_id: id, ...fn }] : [], output_text: body.input[0].output };
      frames = body.stream ? [
        { type: "response.created", response, sequence_number: 0 },
        { type: "response.completed", response, sequence_number: 1 },
      ] : [response];
    } else if (url.endsWith("messages")) {
      if (round > 1) assert.equal(last.content[0].tool_use_id, "call" + (round - 1));
      const block = active ? { type: "tool_use", id, name, input: { turn: round } } : { type: "text", text: last.content[0].content };
      const stop_reason = active ? "tool_use" : "end_turn";
      frames = body.stream ? [{ type: "content_block_start", content_block: block },
        { type: "content_block_delta", delta: active ? { partial_json: fn.arguments } : { text: block.text } },
        { type: "message_delta", delta: { stop_reason } },
        { type: "message_stop" }] : [{ content: [block], stop_reason }];
    } else {
      if (round > 1) assert.equal(last.tool_call_id, "call" + (round - 1));
      const message = active ? { tool_calls: [{ id, function: fn }] } : { content: last.content };
      frames = [{ choices: [{ message, finish_reason: active ? "tool_calls" : "stop" }] }];
      if (body.stream) frames.push("[DONE]");
    }
    return new Response(body.stream ? frames.map((x) => "data: " + (typeof x === "string" ? x : JSON.stringify(x)) + "\n\n").join("") :
      JSON.stringify(frames[0]), { headers: { "content-type": body.stream ? "text/event-stream" : "application/json" } });
  });
  assert.equal(count, 54);
  assert.equal(report.passed, 18);
  assert.ok(!JSON.stringify(report).includes("private"));
});

test("Trae matrix stops on truncated or failed streams", async () => {
  for (const suffix of ["", 'data: {"error":"failure"}\n\ndata: [DONE]\n\n', "data: [DONE]\n\ndata: [DONE]\n\n"]) {
    let n = 0;
    await assert.rejects(runTraeMatrix(live(), async (_, init) => {
      const body = JSON.parse(init.body);
      n++;
      const message = n < 3 || body.stream ? { tool_calls: [{ id: "x" + n, function: {
        name: "lookup_test_value", arguments: JSON.stringify({ turn: body.stream ? 1 : n }) } }] } : { content: body.messages.at(-1).content };
      const json = JSON.stringify({ choices: [{ message, finish_reason: message.tool_calls ? "tool_calls" : "stop" }] });
      return body.stream ? new Response("data: " + json + "\n\n" + suffix, { headers: { "content-type": "text/event-stream" } }) : new Response(json);
    }));
    assert.equal(n, 4);
  }
});

test("Trae matrix cancels rejected responses and rejects an incomplete tool termination", async () => {
  let cancelled = false;
  const body = new ReadableStream({ cancel() { cancelled = true; } });
  await assert.rejects(runTraeMatrix(live(), async () => new Response(body, { status: 429 })));
  assert.equal(cancelled, true);
  let count = 0;
  await assert.rejects(runTraeMatrix(live(), async () => {
    count++;
    const message = { tool_calls: [{ id: "t", function: {
      name: "lookup_test_value", arguments: JSON.stringify({ turn: 1 }),
    } }] };
    return Response.json({ choices: [{ message, finish_reason: "length" }] });
  }));
  assert.equal(count, 1);
});
