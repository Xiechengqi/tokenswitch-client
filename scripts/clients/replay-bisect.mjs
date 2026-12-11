#!/usr/bin/env node
// Replays a captured client request through a Share and bisects what the
// upstream rejects: the whole request, each tool, then system text and the
// rejected tool's description by paragraph, line and sentence.
//
//   TOKENSWITCH_SHARE_URL=https://... ROUTER_API_TOKEN=... \
//     node scripts/clients/replay-bisect.mjs capture.json [--request N] [--max-tokens 32] \
//       [--max-requests 200] [--delay-ms 500] [--report report.json]
//
// The Share URL and key come only from the environment. ROUTER_API_TOKEN_HEADER
// selects the auth header (default: authorization, sent as Bearer). The report
// keeps the status, error type/code and the length and digest of any upstream
// message, never the message itself.
import fs from "node:fs";
import path from "node:path";

import {
  LEVELS,
  bisect,
  classifyResponse,
  replayPath,
  replayHeaders,
  segment,
  textSlots,
  toolSlots,
} from "./lib.mjs";

export function parseArgs(argv) {
  const options = { capture: null, request: 0, maxTokens: 32, maxRequests: 200, delayMs: 500, report: null };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const value = argv[index + 1];
    if (!arg.startsWith("--")) {
      options.capture = arg;
      continue;
    }
    if (arg === "--request") options.request = Number(value);
    else if (arg === "--max-tokens") options.maxTokens = Number(value);
    else if (arg === "--max-requests") options.maxRequests = Number(value);
    else if (arg === "--delay-ms") options.delayMs = Number(value);
    else if (arg === "--report") options.report = value;
    else throw new Error(`unknown argument ${arg}`);
    index += 1;
  }
  if (!options.capture) throw new Error("a capture file is required");
  return options;
}

export function shareConfig(env) {
  const url = env.TOKENSWITCH_SHARE_URL?.trim();
  const token = env.ROUTER_API_TOKEN?.trim();
  if (!url || !token) throw new Error("set TOKENSWITCH_SHARE_URL and ROUTER_API_TOKEN");
  const parsed = new URL(url);
  if (parsed.protocol !== "https:" && !["127.0.0.1", "localhost", "[::1]"].includes(parsed.hostname)) {
    throw new Error("TOKENSWITCH_SHARE_URL must use https unless it is loopback");
  }
  const header = (env.ROUTER_API_TOKEN_HEADER || "authorization").toLowerCase();
  return {
    base: url.replace(/\/+$/, ""),
    auth: header === "authorization" ? { authorization: `Bearer ${token}` } : { [header]: token },
  };
}

/** Caps output so each replay is cheap; keeps the request otherwise intact. */
export function capOutput(body, maxTokens) {
  for (const key of ["max_tokens", "max_output_tokens", "max_completion_tokens"]) {
    if (typeof body[key] === "number") body[key] = Math.min(body[key], maxTokens);
  }
  return body;
}

/** Stands in for removed text: providers reject empty or blank text blocks. */
const PLACEHOLDER_TEXT = ".";

function excerpt(units, kept) {
  const text = kept.map((index) => units[index]).join("");
  return text.trim() ? text : PLACEHOLDER_TEXT;
}

export class Replayer {
  constructor({ record, share, options, fetchImpl = fetch, log = console.error }) {
    this.record = record;
    this.share = share;
    this.options = options;
    this.fetch = fetchImpl;
    this.log = log;
    this.sent = 0;
    this.results = [];
  }

  async send(label, body) {
    if (this.sent >= this.options.maxRequests) throw new Error("--max-requests reached");
    if (this.sent > 0 && this.options.delayMs > 0) {
      await new Promise((resolve) => setTimeout(resolve, this.options.delayMs));
    }
    this.sent += 1;
    const response = await this.fetch(`${this.share.base}${replayPath(this.record.path)}`, {
      method: this.record.method,
      headers: { ...replayHeaders(this.record.headers), ...this.share.auth, "content-type": "application/json" },
      body: JSON.stringify(capOutput(body, this.options.maxTokens)),
    });
    const text = await response.text();
    const result = {
      label,
      ...classifyResponse(response.status, text),
      requestId: response.headers.get("x-request-id") ?? response.headers.get("x-tokenswitch-request-id") ?? undefined,
    };
    this.results.push(result);
    this.log(`${result.outcome.padEnd(8)} ${String(result.status).padEnd(3)} ${label}${result.errorCode ? ` (${result.errorCode})` : ""}`);
    if (result.outcome === "inconclusive") {
      throw new Error(`inconclusive response ${result.status} at "${label}"; nothing narrowed, retry later`);
    }
    return result.outcome === "rejected";
  }

  base() {
    return structuredClone(this.record.body);
  }

  /** Bisects one text slot of `body` at every level, narrowing as it goes. */
  async narrowText(label, prepare, pick) {
    let text = pick(prepare()).get();
    const findings = [];
    for (const level of LEVELS) {
      const units = segment(text, level);
      if (units.length < 2) continue;
      const kept = await bisect(units, (indices) => {
        const body = prepare();
        pick(body).set(excerpt(units, indices));
        return this.send(`${label} ${level} ${indices[0]}..${indices.at(-1)}/${units.length}`, body);
      });
      text = excerpt(units, kept);
      findings.push({ level, units: units.length, kept: kept.length, excerpt: text });
    }
    return findings;
  }

  /** Body with every system text slot replaced by the placeholder. */
  neutralText(body) {
    for (const slot of textSlots(body)) slot.set(PLACEHOLDER_TEXT);
    return body;
  }

  onlyTool(index) {
    const body = this.neutralText(this.base());
    body.tools = [body.tools[index]];
    delete body.tool_choice;
    return body;
  }

  withoutTools() {
    const body = this.base();
    delete body.tools;
    delete body.tool_choice;
    return body;
  }

  async run() {
    const report = { path: replayPath(this.record.path), steps: [] };
    if (!(await this.send("whole request", this.base()))) {
      report.conclusion = "accepted";
      return report;
    }
    // Each tool is tried alone with neutral system text, so a rejection of
    // the system text cannot be mistaken for one of the tool.
    const tools = toolSlots(this.base());
    let toolsRequired = false;
    if (tools.length > 0) {
      toolsRequired = !(await this.send("without tools", this.withoutTools()));
      for (const tool of tools) {
        if (!(await this.send(`only tool ${tool.name}`, this.onlyTool(tool.index)))) continue;
        const findings = await this.narrowText(
          `tool ${tool.name}`,
          () => this.onlyTool(tool.index),
          (body) => toolSlots(body)[0],
        );
        report.steps.push({ kind: "tool", name: tool.name, findings });
      }
    }
    // System text is bisected without tools. Only when the rejection needs the
    // tools and no single tool explains it are all tools kept.
    const keepTools = toolsRequired && report.steps.length === 0;
    const prepare = () => (keepTools ? this.base() : this.withoutTools());
    const labels = textSlots(prepare()).map((slot) => slot.label);
    for (const [index, label] of labels.entries()) {
      const only = () => {
        const body = prepare();
        textSlots(body).forEach((slot, at) => { if (at !== index) slot.set(PLACEHOLDER_TEXT); });
        return body;
      };
      if (!(await this.send(`only ${label}`, only()))) continue;
      const findings = await this.narrowText(label, only, (body) => textSlots(body)[index]);
      report.steps.push({ kind: "text", slot: label, findings });
    }
    report.conclusion = report.steps.length > 0 ? "narrowed" : "rejected_as_a_whole";
    return report;
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const capture = JSON.parse(fs.readFileSync(options.capture, "utf8"));
  const record = capture.requests?.[options.request];
  if (!record?.body || typeof record.body !== "object") {
    throw new Error(`request ${options.request} has no JSON body`);
  }
  const replayer = new Replayer({ record, share: shareConfig(process.env), options });
  const report = await replayer.run();
  report.requests = replayer.results;
  const output = `${JSON.stringify(report, null, 2)}\n`;
  if (options.report) fs.writeFileSync(options.report, output, { mode: 0o600 });
  else process.stdout.write(output);
}

if (process.argv[1] && path.resolve(process.argv[1]) === new URL(import.meta.url).pathname) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(2);
  });
}
