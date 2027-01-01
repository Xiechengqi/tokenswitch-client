/**
 * 从各种错误对象中提取错误信息
 * @param error 错误对象
 * @returns 提取的错误信息字符串
 */
export const extractErrorMessage = (error: unknown): string => {
  if (!error) return "";
  if (typeof error === "string") {
    return error;
  }
  if (error instanceof Error && error.message.trim()) {
    return error.message;
  }

  if (typeof error === "object") {
    const errObject = error as Record<string, unknown>;

    const candidate = errObject.message ?? errObject.error ?? errObject.detail;
    if (typeof candidate === "string" && candidate.trim()) {
      return candidate;
    }

    const payload = errObject.payload;
    if (typeof payload === "string" && payload.trim()) {
      return payload;
    }
    if (payload && typeof payload === "object") {
      const payloadObj = payload as Record<string, unknown>;
      const payloadCandidate =
        payloadObj.message ?? payloadObj.error ?? payloadObj.detail;
      if (typeof payloadCandidate === "string" && payloadCandidate.trim()) {
        return payloadCandidate;
      }
    }
  }

  return "";
};

/** Only for protocol checks. Never render the unfiltered HTTP diagnostic. */
export function errorDetail(error: unknown): string {
  const detail = (error as { detail?: unknown } | null)?.detail;
  return typeof detail === "string" ? detail : extractErrorMessage(error);
}

/** Check the whole diagnostic before shortening it so a partial credential cannot leak. */
export function sensitiveErrorDetail(text: string): boolean {
  // Short decimal status/exit codes are useful. Keep explicit OAuth fields private.
  return /\bbearer\s+\S|(?:token|secret|password|api[_ -]?key|authorization|cookie|(?:\b|[_-])state|authorization[_ -]?code)["']?\s*[:=]|state mismatch: expected/i.test(text) ||
    /(?:\b|[_-])code["']?\s*[:=](?!\s*\d{1,5}(?=$|[\s,;)}\]]|\.(?:\s|$)))/i.test(text) ||
    /\b(?:sk[-_]|ksk_|gh[pousr]_|github_pat_|AIza|eyJ)[\w.-]{6,}|\b(?=[\w-]*\d)[\w-]{32,}\b|[\w-]+#[\w-]+/i.test(text);
}

export function safeErrorDetail(raw: string): string {
  const text = raw.trim().replace(/^(?:(?:HttpResponse)?Error:\s*)+/i, "");
  if (/<(?:!doctype|\/?[a-z][\w-]*\b)[^>]*>/i.test(text) || sensitiveErrorDetail(text)) return "";
  return text.length > 200 ? text.slice(0, 200) + "…" : text;
}
