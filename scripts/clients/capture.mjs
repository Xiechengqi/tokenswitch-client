#!/usr/bin/env node
// Captures the HTTP requests an agent client sends, on loopback only.
//
//   node scripts/clients/capture.mjs --out capture.json [--port 0] [--count N] [-- <client command...>]
//
// Every request is answered with a 400 so the client stops without retrying;
// nothing is forwarded upstream. Credential headers are redacted before the
// capture is written (mode 0600). With a command, the client runs in a fresh
// empty working directory, which is deleted on exit, with base URL variables
// pointing at the capture server and placeholder credentials. Run the client
// with an isolated config so it does not read real projects or accounts.
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";

import { isLoopbackHost, redactHeaders, redactPath } from "./lib.mjs";

const MAX_BODY_BYTES = 32 * 1024 * 1024;
const PLACEHOLDER_TOKEN = "capture-placeholder-token";

export function parseArgs(argv) {
  const options = { host: "127.0.0.1", port: 0, count: Infinity, out: null, command: [] };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--") {
      options.command = argv.slice(index + 1);
      break;
    }
    const value = argv[index + 1];
    if (arg === "--out") options.out = value;
    else if (arg === "--port") options.port = Number(value);
    else if (arg === "--count") options.count = Number(value);
    else if (arg === "--host") options.host = value;
    else throw new Error(`unknown argument ${arg}`);
    index += 1;
  }
  if (!options.out) throw new Error("--out is required");
  if (!isLoopbackHost(options.host)) throw new Error("capture listens on loopback only");
  if (!Number.isInteger(options.port) || options.port < 0 || options.port > 65535) {
    throw new Error("--port must be 0-65535");
  }
  if (!(options.count > 0)) throw new Error("--count must be positive");
  return options;
}

export function captureRecord(request, body) {
  const text = body.toString("utf8");
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    // Kept as text below.
  }
  return {
    capturedAt: new Date().toISOString(),
    method: request.method,
    path: redactPath(request.url),
    headers: redactHeaders(request.headers),
    ...(json !== null ? { body: json } : { bodyText: text }),
  };
}

export function startCaptureServer({ host, port, onRequest }) {
  const server = http.createServer((request, response) => {
    const chunks = [];
    let size = 0;
    request.on("data", (chunk) => {
      size += chunk.length;
      if (size > MAX_BODY_BYTES) {
        response.writeHead(413).end();
        request.destroy();
        return;
      }
      chunks.push(chunk);
    });
    request.on("end", () => {
      if (size > MAX_BODY_BYTES) return;
      onRequest(captureRecord(request, Buffer.concat(chunks)));
      const payload = JSON.stringify({
        type: "error",
        error: { type: "invalid_request_error", message: "captured locally; no upstream" },
      });
      response.writeHead(400, { "content-type": "application/json" }).end(payload);
    });
  });
  return new Promise((resolve) => server.listen(port, host, () => resolve(server)));
}

function writeCapture(file, records) {
  fs.writeFileSync(file, `${JSON.stringify({ schemaVersion: 1, requests: records }, null, 2)}\n`, {
    mode: 0o600,
  });
  // The mode above only applies when the file is created.
  fs.chmodSync(file, 0o600);
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const records = [];
  let finish;
  const done = new Promise((resolve) => { finish = resolve; });
  const server = await startCaptureServer({
    host: options.host,
    port: options.port,
    onRequest: (record) => {
      records.push(record);
      console.error(`captured ${record.method} ${record.path.split("?")[0]}`);
      if (records.length >= options.count) finish("count");
    },
  });
  const { port } = server.address();
  const baseUrl = `http://${options.host === "::1" ? "[::1]" : options.host}:${port}`;
  console.error(`capture listening on ${baseUrl}`);

  let workdir = null;
  let child = null;
  const cleanup = () => {
    if (child && child.exitCode === null) child.kill("SIGTERM");
    if (workdir) fs.rmSync(workdir, { recursive: true, force: true });
    workdir = null;
  };
  process.on("SIGINT", () => finish("signal"));
  process.on("SIGTERM", () => finish("signal"));
  try {
    if (options.command.length > 0) {
      workdir = fs.mkdtempSync(path.join(os.tmpdir(), "tokenswitch-capture-"));
      child = spawn(options.command[0], options.command.slice(1), {
        cwd: workdir,
        stdio: "inherit",
        env: {
          ...process.env,
          CAPTURE_BASE_URL: baseUrl,
          ANTHROPIC_BASE_URL: baseUrl,
          ANTHROPIC_AUTH_TOKEN: PLACEHOLDER_TOKEN,
          ANTHROPIC_API_KEY: PLACEHOLDER_TOKEN,
          OPENAI_BASE_URL: `${baseUrl}/v1`,
          OPENAI_API_KEY: PLACEHOLDER_TOKEN,
        },
      });
      child.on("exit", () => finish("exit"));
      child.on("error", (error) => {
        console.error(`client failed to start: ${error.message}`);
        finish("exit");
      });
    }
    const reason = await done;
    console.error(`capture stopped (${reason}); ${records.length} request(s)`);
  } finally {
    cleanup();
    server.close();
    writeCapture(options.out, records);
  }
  process.exit(0);
}

if (process.argv[1] && path.resolve(process.argv[1]) === new URL(import.meta.url).pathname) {
  main().catch((error) => {
    console.error(error.message);
    process.exit(2);
  });
}
