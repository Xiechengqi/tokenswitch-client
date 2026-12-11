#!/usr/bin/env node
// Turns one captured request into a regression fixture with personal data
// removed, ready to embed in a Rust test.
//
//   node scripts/clients/synthesize-fixture.mjs capture.json --out fixture.json [--request N] [--keep-user]
//
// Kept: client-identifying headers, system text, tool definitions and request
// controls, because those are the client's templates that providers react to.
// Replaced: user and assistant turns (unless --keep-user), home directory
// paths, e-mail addresses, UUIDs and long tokens.
import fs from "node:fs";
import path from "node:path";

import { FIXTURE_HEADERS, REDACTED } from "./lib.mjs";

const USER_TEXT = "Synthetic user turn.";
const ASSISTANT_TEXT = "Synthetic assistant turn.";

const SCRUBBERS = [
  // Home directories on Linux, macOS and Windows.
  [/\/home\/[^/\s"'`]+/g, "/home/user"],
  [/\/Users\/[^/\s"'`]+/g, "/Users/user"],
  [/([A-Za-z]:\\\\?Users\\\\?)[^\\\s"'`]+/g, "$1user"],
  [/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "user@example.com"],
  [/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi, "00000000-0000-4000-8000-000000000000"],
  // Bearer-like secrets: long runs of token characters with a known prefix.
  [/\b(sk|pk|rk|ghp|gho|ghu|xox[abp]|eyJ)[A-Za-z0-9_\-.]{16,}/g, "<token>"],
];

export function scrubText(text) {
  return SCRUBBERS.reduce((value, [pattern, replacement]) => value.replace(pattern, replacement), text);
}

export function scrubValue(value) {
  if (typeof value === "string") return scrubText(value);
  if (Array.isArray(value)) return value.map(scrubValue);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, scrubValue(item)]));
  }
  return value;
}

const TOOL_RESULT_TEXT = "Synthetic tool result.";

function replaceBlock(block, text) {
  if (["text", "input_text", "output_text"].includes(block?.type)) return { ...block, text };
  if (block?.type === "tool_result") return { ...block, content: TOOL_RESULT_TEXT };
  return block;
}

/**
 * Replaces conversation content while keeping its structure (tool calls,
 * tool results, images), so the fixture exercises the same conversion paths.
 */
function replaceTurn(item) {
  if (!item || typeof item !== "object") return item;
  if (item.type === "function_call_output") return { ...item, output: TOOL_RESULT_TEXT };
  if (item.role === "tool") return { ...item, content: TOOL_RESULT_TEXT };
  if (!["user", "assistant"].includes(item.role)) return item;
  const text = item.role === "assistant" ? ASSISTANT_TEXT : USER_TEXT;
  if (typeof item.content === "string") return { ...item, content: text };
  if (Array.isArray(item.content)) return { ...item, content: item.content.map((block) => replaceBlock(block, text)) };
  return item;
}

/** Gemini `contents` turns: roles `user` / `model`, content in `parts`. */
function replaceGeminiTurn(item) {
  if (!item || typeof item !== "object" || !Array.isArray(item.parts)) return item;
  const text = item.role === "model" ? ASSISTANT_TEXT : USER_TEXT;
  const parts = item.parts.map((part) => {
    if (typeof part?.text === "string") return { ...part, text };
    if (part?.functionResponse) {
      return { ...part, functionResponse: { ...part.functionResponse, response: { output: TOOL_RESULT_TEXT } } };
    }
    return part;
  });
  return { ...item, parts };
}

export function synthesizeFixture(record, { keepUser = false } = {}) {
  const headers = Object.fromEntries(
    Object.entries(record.headers ?? {}).filter(
      ([name, value]) => FIXTURE_HEADERS.has(name.toLowerCase()) && value !== REDACTED,
    ),
  );
  const body = structuredClone(record.body);
  for (const key of ["messages", "input"]) {
    if (!Array.isArray(body[key]) || keepUser) continue;
    body[key] = body[key].map(replaceTurn);
  }
  // Gemini, directly or wrapped in a Code Assist `request` envelope.
  for (const holder of [body, body.request]) {
    if (keepUser || !holder || typeof holder !== "object" || !Array.isArray(holder.contents)) continue;
    holder.contents = holder.contents.map(replaceGeminiTurn);
  }
  // Request metadata carries account and session identifiers.
  delete body.metadata;
  delete body.prompt_cache_key;
  delete body.user;
  return {
    schemaVersion: 1,
    synthesizedFrom: "scripts/clients/synthesize-fixture.mjs",
    method: record.method,
    path: String(record.path ?? "").split("?")[0],
    headers: scrubValue(headers),
    body: scrubValue(body),
  };
}

export function parseArgs(argv) {
  const options = { capture: null, out: null, request: 0, keepUser: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--keep-user") options.keepUser = true;
    else if (arg === "--out") options.out = argv[++index];
    else if (arg === "--request") options.request = Number(argv[++index]);
    else if (!arg.startsWith("--")) options.capture = arg;
    else throw new Error(`unknown argument ${arg}`);
  }
  if (!options.capture || !options.out) throw new Error("usage: synthesize-fixture.mjs capture.json --out fixture.json");
  return options;
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  const capture = JSON.parse(fs.readFileSync(options.capture, "utf8"));
  const record = capture.requests?.[options.request];
  if (!record?.body || typeof record.body !== "object") {
    throw new Error(`request ${options.request} has no JSON body`);
  }
  const fixture = synthesizeFixture(record, options);
  fs.writeFileSync(options.out, `${JSON.stringify(fixture, null, 2)}\n`);
  console.error(`fixture written to ${options.out}; review it before committing`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === new URL(import.meta.url).pathname) {
  try {
    main();
  } catch (error) {
    console.error(error.message);
    process.exit(2);
  }
}
