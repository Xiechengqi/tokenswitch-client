// Shared helpers for the agent client capture, replay and fixture scripts.
// See docs/provider/agent-client-compatibility.md for the runbook.
import crypto from "node:crypto";

/** Header values never written to disk or sent on replay as captured. */
export const SECRET_HEADERS = new Set([
  "authorization",
  "proxy-authorization",
  "x-api-key",
  "api-key",
  "x-goog-api-key",
  "cookie",
  "set-cookie",
  "chatgpt-account-id",
]);

/** Headers a replay must not copy: the transport sets them itself. */
const HOP_HEADERS = new Set([
  "host",
  "connection",
  "content-length",
  "transfer-encoding",
  "keep-alive",
  "upgrade",
  "accept-encoding",
  "expect",
]);

/** Headers kept in a synthesized fixture: those that identify the client. */
export const FIXTURE_HEADERS = new Set([
  "user-agent",
  "x-app",
  "anthropic-version",
  "anthropic-beta",
  "originator",
  "openai-beta",
  "x-stainless-lang",
  "x-stainless-package-version",
  "x-stainless-runtime",
  "x-grok-client-identifier",
  "x-grok-client-version",
  "content-type",
  "accept",
]);

export const REDACTED = "<redacted>";

export function redactHeaders(headers) {
  const result = {};
  for (const [name, value] of Object.entries(headers)) {
    const key = name.toLowerCase();
    result[key] = SECRET_HEADERS.has(key) ? REDACTED : value;
  }
  return result;
}

/** Headers to send on replay: captured client headers minus transport and secrets. */
// Query parameters that can carry a credential, e.g. Google's `?key=`.
const SECRET_QUERY_PARAM = /key|token|secret|password|passwd|auth|sig|credential|session/i;

const splitPath = (requestPath) => new URL(String(requestPath ?? ""), "http://capture.invalid");

/** Request path with credential-like query values replaced before it is written to disk. */
export function redactPath(requestPath) {
  const url = splitPath(requestPath);
  for (const name of [...new Set(url.searchParams.keys())]) {
    if (SECRET_QUERY_PARAM.test(name)) url.searchParams.set(name, REDACTED);
  }
  return `${url.pathname}${url.search}`;
}

/** Request path to replay: redacted parameters are dropped, the Share authenticates by header. */
export function replayPath(requestPath) {
  const url = splitPath(requestPath);
  for (const name of [...new Set(url.searchParams.keys())]) {
    if (SECRET_QUERY_PARAM.test(name) || url.searchParams.getAll(name).includes(REDACTED)) url.searchParams.delete(name);
  }
  return `${url.pathname}${url.search}`;
}

export function replayHeaders(headers) {
  const result = {};
  for (const [name, value] of Object.entries(headers)) {
    const key = name.toLowerCase();
    if (SECRET_HEADERS.has(key) || HOP_HEADERS.has(key) || value === REDACTED) continue;
    result[key] = Array.isArray(value) ? value.join(", ") : value;
  }
  return result;
}

export function isLoopbackHost(host) {
  return host === "127.0.0.1" || host === "::1" || host === "localhost";
}

/** Short digest for logging a value without its content. */
export function digest(text) {
  return crypto.createHash("sha256").update(String(text)).digest("hex").slice(0, 12);
}

// ---------------------------------------------------------------------------
// Request text locations

/**
 * Text slots of a request body that a provider may reject, each with a getter
 * and setter, across Claude Messages, Chat Completions and Responses bodies.
 */
export function textSlots(body) {
  const slots = [];
  const push = (label, get, set) => slots.push({ label, get, set });
  if (typeof body.system === "string") {
    push("system", () => body.system, (value) => { body.system = value; });
  } else if (Array.isArray(body.system)) {
    body.system.forEach((block, index) => {
      if (block && typeof block.text === "string") {
        push(`system[${index}]`, () => block.text, (value) => { block.text = value; });
      }
    });
  }
  if (typeof body.instructions === "string") {
    push("instructions", () => body.instructions, (value) => { body.instructions = value; });
  }
  const messages = Array.isArray(body.messages) ? body.messages : Array.isArray(body.input) ? body.input : [];
  const field = Array.isArray(body.messages) ? "messages" : "input";
  messages.forEach((message, index) => {
    if (!message || !["system", "developer"].includes(message.role)) return;
    if (typeof message.content === "string") {
      push(`${field}[${index}]`, () => message.content, (value) => { message.content = value; });
    } else if (Array.isArray(message.content)) {
      message.content.forEach((part, at) => {
        if (part && typeof part.text === "string") {
          push(`${field}[${index}].content[${at}]`, () => part.text, (value) => { part.text = value; });
        }
      });
    }
  });
  return slots;
}

/** Tool definitions with a description, across the three body shapes. */
export function toolSlots(body) {
  if (!Array.isArray(body.tools)) return [];
  return body.tools.flatMap((tool, index) => {
    const holder = tool?.function && typeof tool.function === "object" ? tool.function : tool;
    if (!holder || typeof holder.description !== "string") return [];
    return [{
      index,
      name: holder.name ?? `#${index}`,
      get: () => holder.description,
      set: (value) => { holder.description = value; },
    }];
  });
}

// ---------------------------------------------------------------------------
// Segmentation

export const LEVELS = ["paragraph", "line", "sentence"];

/**
 * Splits `text` into units whose concatenation is exactly `text`, so any
 * subset joined in order is a faithful excerpt.
 */
export function segment(text, level) {
  let units;
  if (level === "paragraph") units = text.match(/[^\n]*(?:\n(?!\n)[^\n]*)*(?:\n\n+|$)/g) ?? [];
  else if (level === "line") units = text.match(/[^\n]*(?:\n|$)/g) ?? [];
  else if (level === "sentence") units = sentences(text);
  else throw new Error(`unknown level ${level}`);
  units = units.filter((unit) => unit.length > 0);
  if (units.join("") !== text) throw new Error(`segmentation lost text at ${level}`);
  return units;
}

/**
 * A sentence ends at a line break, at a CJK terminator, or at `.`, `!` or
 * `?` followed by whitespace (so `3.5` and `a.b` stay whole). Trailing
 * whitespace belongs to the sentence it follows.
 */
function sentences(text) {
  const units = [];
  let start = 0;
  let index = 0;
  while (index < text.length) {
    const char = text[index];
    let end = -1;
    if (char === "\n") end = index + 1;
    else if ("。！？".includes(char)) end = index + 1;
    else if (".!?".includes(char)) {
      let after = index + 1;
      while (after < text.length && ".!?".includes(text[after])) after += 1;
      if (after === text.length || /\s/.test(text[after])) end = after;
      else index = after - 1;
    }
    if (end > 0) {
      while (end < text.length && /[ \t]/.test(text[end])) end += 1;
      units.push(text.slice(start, end));
      start = end;
      index = end;
    } else {
      index += 1;
    }
  }
  if (start < text.length) units.push(text.slice(start));
  return units;
}

/**
 * Smallest contiguous-halving subset of `units` for which `rejects` still
 * holds. When neither half rejects alone, the rejection needs both, so the
 * current set is returned. `rejects` receives the kept unit indices.
 */
export async function bisect(units, rejects) {
  let kept = units.map((_, index) => index);
  while (kept.length > 1) {
    const middle = Math.ceil(kept.length / 2);
    const first = kept.slice(0, middle);
    const second = kept.slice(middle);
    if (await rejects(first)) kept = first;
    else if (await rejects(second)) kept = second;
    else break;
  }
  return kept;
}

// ---------------------------------------------------------------------------
// Response classification

/**
 * Classifies a Share response without retaining the upstream message: only
 * the status, error type/code and the message length and digest are kept.
 */
// Only these say something about the request content. Auth, rate limit,
// size and upstream failures (401, 413, 429, 5xx, ...) are inconclusive: a
// bisect step that counted them as rejections would blame innocent text.
const CONTENT_REJECTION_STATUSES = new Set([400, 403, 422]);
const TRANSIENT_ERROR_TYPES = new Set(["overloaded_error", "rate_limit_error", "api_error", "authentication_error", "timeout_error"]);

export function classifyResponse(status, text) {
  const ok = status >= 200 && status < 300;
  const result = { status, outcome: ok ? "accepted" : CONTENT_REJECTION_STATUSES.has(status) ? "rejected" : "inconclusive" };
  const errors = [];
  const tryParse = (raw) => {
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  };
  const whole = tryParse(text);
  if (whole) errors.push(whole);
  let lastEvent = "";
  for (const line of text.split("\n")) {
    if (line.startsWith("event:")) lastEvent = line.slice(6).trim();
    if (!line.startsWith("data:")) continue;
    const data = tryParse(line.slice(5).trim());
    if (!data) continue;
    if (lastEvent === "error" || data.type === "error" || data.error || data.type === "response.failed") {
      errors.push(data);
    }
  }
  const error = errors.map((item) => item.error ?? item.response?.error ?? (item.type === "error" ? item : null)).find(Boolean);
  if (error) {
    if (result.outcome === "accepted") {
      result.outcome = TRANSIENT_ERROR_TYPES.has(String(error.type)) ? "inconclusive" : "rejected";
    }
    if (error.type) result.errorType = String(error.type);
    if (error.code) result.errorCode = String(error.code);
    if (typeof error.message === "string") {
      result.messageLength = error.message.length;
      result.messageDigest = digest(error.message);
    }
  }
  return result;
}
