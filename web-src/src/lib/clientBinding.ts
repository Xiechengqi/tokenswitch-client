import { clientFetch, responseError } from "./providerErrors";

// A Client hostname can be reassigned. Read its binding without credentials
// before accessing persisted logins, and pin this document to its first target.
const STORAGE = "tokenswitch_client_binding";
let binding = "";
let pending: Promise<void> | undefined;

export function initializeClientBinding(): Promise<void> {
  if (!pending)
    pending = loadBinding().catch((e) => {
      pending = undefined;
      throw e;
    });
  return pending;
}

async function loadBinding() {
  const response = await clientFetch("/web-api/router/client-binding", {
    credentials: "omit",
    redirect: "error",
    cache: "no-store",
    signal: AbortSignal.timeout(12_000),
  });
  if (!response.ok) {
    // Routers predating the binding endpoint do not support immediate release.
    if (
      [401, 403, 404].includes(response.status) &&
      !localStorage.getItem(STORAGE)
    )
      return;
    throw await responseError(response);
  }
  const data = await response.json();
  if (typeof data.binding !== "string" || !/^[a-f0-9]{64}$/.test(data.binding))
    throw new Error("Client binding unavailable");
  const previous = localStorage.getItem(STORAGE);
  if (previous !== data.binding && (previous || data.reused)) {
    localStorage.removeItem("tokenswitch_router_auth_v2");
    localStorage.removeItem("tokenswitch_client_token");
  }
  localStorage.setItem(STORAGE, data.binding);
  binding = data.binding;
}

export function clientBindingHeaders(): Record<string, string> {
  if (!binding) return {};
  if (localStorage.getItem(STORAGE) !== binding)
    throw new Error("Client changed. Reload to continue.");
  return { "x-client-binding": binding };
}
