export function fieldErrorClass(invalid: boolean): string {
  return invalid ? "border-destructive focus-visible:ring-destructive" : "";
}

export function protocolLabel(protocol: string): string {
  switch (protocol) {
    case "anthropic_messages":
      return "Claude / Anthropic Messages";
    case "open_ai_chat":
      return "OpenAI Chat Completions";
    case "open_ai_responses":
      return "OpenAI Responses";
    case "gemini_native":
      return "Gemini Native";
    default:
      return protocol;
  }
}

export function authSchemeLabel(scheme: string, protocol: string): string {
  switch (scheme) {
    case "api_key":
      return protocol === "gemini_native" ? "x-goog-api-key" : "x-api-key";
    case "bearer":
      return "Authorization: Bearer";
    case "custom_header":
      return "Custom Header";
    case "query":
      return "Query parameter";
    default:
      return scheme;
  }
}
