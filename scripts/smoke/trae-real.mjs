#!/usr/bin/env node
// Black-box Share checks. The operator owns the account-to-Share mapping.
// Never execute tool output, persist transcripts, or promote provider status.
import { randomBytes } from "node:crypto";
import { pathToFileURL } from "node:url";

const channels = ["trae_solo", "trae_raw_chat", "trae_raw_chat_intl"];
const paths = ["chat/completions", "responses", "messages"];
const schema = { type: "object", properties: { turn: { type: "integer" } }, required: ["turn"] };
const name = "lookup_test_value";
const question = "Call lookup_test_value with turn 1, then with turn 2. After both results reply only with the second value.";
const check = (ok) => { if (!ok) throw new Error("invalid Trae acceptance result"); };
const user = { role: "user", content: question };

function request(model, path, stream, calls, previous) {
  const base = { model, stream };
  const active = calls.length < 2;
  const fn = { name, parameters: schema };
  if (path === "responses") {
    const input = previous ? [{ type: "function_call_output", call_id: calls.at(-1).id, output: calls.at(-1).result }] : [user];
    return { ...base, input, previous_response_id: previous,
      ...(active && { tools: [{ type: "function", ...fn }], tool_choice: "required" }) };
  }
  const messages = [user];
  for (const { id, turn, result } of calls) {
    if (path === "messages") {
      messages.push({ role: "assistant", content: [{ type: "tool_use", name, id, input: { turn } }] },
        { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: result }] });
    } else {
      messages.push({ role: "assistant", content: null, tool_calls: [{ type: "function", id,
        function: { name, arguments: JSON.stringify({ turn }) } }] }, { role: "tool", tool_call_id: id, content: result });
    }
  }
  if (path === "messages") return { ...base, messages, max_tokens: 512,
    ...(active && { tools: [{ name, input_schema: schema }], tool_choice: { type: "tool", name } }) };
  return { ...base, messages, ...(stream && { stream_options: { include_usage: true } }),
    ...(active && { tools: [{ type: "function", function: fn }], tool_choice: "required" }) };
}

function completion(path, frames, stream) {
  const done = frames.filter((x) => x === "[DONE]").length;
  if (stream && path === "chat/completions") check(done === 1 && frames.at(-1) === "[DONE]");
  check(done <= 1 && (!done || frames.at(-1) === "[DONE]"));
  const data = frames.filter((x) => x !== "[DONE]");
  check(data.length && !data.some((x) => x.error || x.type === "error" || x.type === "response.failed"));
  if (path === "responses") {
    const r = stream ? data.at(-1).response : data[0];
    if (stream) {
      check(data[0].type === "response.created" && data[0].response.id === r.id);
      check(data.every((x, i) => x.sequence_number === i));
      check(data.at(-1).type === "response.completed" && data.filter((x) => x.type === "response.completed").length === 1);
    }
    check(r.id && r.status === "completed");
    const calls = r.output.filter((x) => x.type === "function_call");
    check(calls.length <= 1);
    const call = calls[0];
    return { previous: r.id, id: call?.call_id, name: call?.name, args: call?.arguments,
      text: r.output_text ?? r.output.flatMap((x) => x.content ?? []).map((x) => x.text).join("") };
  }
  if (path === "messages") {
    if (stream) check(data.at(-1).type === "message_stop" && data.filter((x) => x.type === "message_stop").length === 1);
    const blocks = stream ? data.filter((x) => x.type === "content_block_start").map((x) => x.content_block) : data[0].content;
    const calls = blocks.filter((x) => x.type === "tool_use");
    check(calls.length <= 1);
    const deltas = data.map((x) => x.delta).filter(Boolean);
    const reasons = stream ? deltas.map((x) => x.stop_reason).filter(Boolean) : [data[0].stop_reason];
    check(reasons.length === 1 && reasons[0] === (calls.length ? "tool_use" : "end_turn"));
    return { id: calls[0]?.id, name: calls[0]?.name,
      args: stream ? deltas.map((x) => x.partial_json).join("") : JSON.stringify(calls[0]?.input),
      text: (stream ? deltas : blocks).map((x) => x.text).join("") };
  }
  if (stream) check(data.every((x) => !x.usage || x.choices.length === 0));
  const choices = data.flatMap((x) => x.choices);
  const messages = choices.map((x) => x.message ?? x.delta);
  const calls = messages.flatMap((x) => x.tool_calls ?? []);
  check(calls.length <= 1);
  const finished = choices.filter((x) => x.finish_reason);
  check(finished.length === 1 && choices.at(-1).finish_reason === (calls.length ? "tool_calls" : "stop"));
  return { id: calls[0]?.id, name: calls[0]?.function?.name, args: calls[0]?.function?.arguments,
    text: messages.map((x) => x.content).join("") };
}

async function read(response, path, stream) {
  if (response.status !== 200 || !response.body ||
      (stream && !response.headers.get("content-type")?.startsWith("text/event-stream"))) {
    await response.body?.cancel();
    throw new Error("unexpected Trae acceptance response");
  }
  let bytes = 0;
  let text = "";
  const decoder = new TextDecoder("utf-8", { fatal: true });
  for await (const chunk of response.body) {
    bytes += chunk.length;
    check(bytes <= 4 * 1024 * 1024);
    text += decoder.decode(chunk, { stream: true });
  }
  text += decoder.decode();
  const frames = stream ? text.split(/\r\n|\r|\n/).filter((s) => s.startsWith("data:")).map((s) => {
    const value = s.slice(5).trim();
    return value === "[DONE]" ? value : JSON.parse(value);
  }) : [JSON.parse(text)];
  return completion(path, frames, stream);
}

export async function runTraeMatrix(env, send = fetch) {
  if (env.RUN_REAL !== "1" || !env.TOKENSWITCH_TRAE_ACCEPTANCE) return { status: "blocked", passed: 0 };
  const inputs = JSON.parse(env.TOKENSWITCH_TRAE_ACCEPTANCE);
  // Preflight the entire matrix before the first potentially billable call.
  const targets = channels.map((channel) => {
    const { baseUrl, token, model } = inputs[channel];
    const url = new URL(baseUrl);
    check(url.protocol === "https:" || (url.protocol === "http:" && ["127.0.0.1", "[::1]", "localhost"].includes(url.hostname)));
    check(!url.username && !url.password && !url.search && !url.hash);
    check(typeof token === "string" && token.length && !/\s/.test(token));
    check(typeof model === "string" && model.trim() === model && model && model.toLowerCase() !== "auto");
    return { channel, base: url.href.replace(/\/+$/, ""), token, model };
  });
  check(new Set(targets.map((t) => JSON.stringify([t.base, t.token]))).size === channels.length);
  const passed = [];
  for (const { channel, base, token, model } of targets) {
    for (const path of paths) for (const stream of [false, true]) {
      const calls = [];
      let previous;
      for (let round = 1; round <= 3; round++) {
        const response = await send(base + "/v1/" + path, {
          method: "POST", redirect: "error", signal: AbortSignal.timeout(90000),
          headers: { authorization: "Bearer " + token, "content-type": "application/json",
            ...(path === "messages" && { "anthropic-version": "2023-06-01" }) },
          body: JSON.stringify(request(model, path, stream, calls, previous)),
        });
        const reply = await read(response, path, stream);
        previous = reply.previous;
        if (round === 3) {
          check(!reply.id && reply.text.trim() === calls[1].result);
        } else {
          check(reply.name === name && typeof reply.id === "string" && reply.id && !calls.some((x) => x.id === reply.id));
          check(JSON.parse(reply.args).turn === round);
          calls.push({ id: reply.id, turn: round, result: randomBytes(8).toString("hex") });
        }
      }
      passed.push({ channel, path, stream });
    }
  }
  return { status: "client_contract_passed", passed: passed.length, cases: passed };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const report = await runTraeMatrix(process.env);
    console.log(JSON.stringify(report));
    if (report.status === "blocked") process.exitCode = 2;
  } catch {
    console.error("Trae acceptance failed. Check the three dedicated Share bindings and tool settings.");
    process.exitCode = 1;
  }
}
