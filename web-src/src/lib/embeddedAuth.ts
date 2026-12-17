/** Credentials are scoped to this Client window and never written to browser storage. */
const HEADER = "x-tokenswitch-client-web-session";
let credential: { token: string; expiresAt: number } | null = null;
let pending: Promise<void> | null = null;
let disabled = false;
let listenerInstalled = false;

let workspaceHandshake: { origin: string; nonce: string; ready?: boolean; provider?: boolean } | undefined;

export function reportTenantProvider(leaseId: string) {
  const handshake = workspaceHandshake;
  if (!handshake || handshake.provider || !embeddedSessionToken()) return;
  handshake.provider = true;
  window.parent.postMessage({
    type: "cc-client-workspace-provider", nonce: handshake.nonce, leaseId,
  }, handshake.origin);
}

/** A ticket exchange alone does not establish that the tenant UI is usable. */
export function reportTenantReady(leaseId: string) {
  const handshake = workspaceHandshake;
  if (!handshake || handshake.ready || !embeddedSessionToken()) return;
  handshake.ready = true;
  window.parent.postMessage({
    type: "cc-client-workspace-ready", nonce: handshake.nonce, leaseId,
  }, handshake.origin);
}

let ownerWindow = false;
let prompt: "first" | "password" | undefined;
export function takePasswordPrompt() {
  const value = prompt;
  prompt = undefined;
  return value;
}
let standalone = false;
let enteredStandalone = false;
let tenantContext = false;

/** A tenant frame must never fall back to a stored owner login, even after logout. */
export function confirmTenantWindow(): void {
  if (embeddedSessionToken()) tenantContext = true;
}

/** The workspace root resolves the current lease and resumes the Router login. */
export function shouldResumeStandalone(): boolean {
  return enteredStandalone && !disabled && !credential && window.parent === window;
}

// Router launch metadata is lease-only. New rentals can use the physical
// Client hostname, including *.localhost, instead of the legacy rent- alias.
// This selects the sign-in flow. Only the authenticated context grants access.
export function isTenantWindow(): boolean {
  return standalone || tenantContext ||
    /^rent-[a-f0-9]{20}\./i.test(window.location.hostname);
}
async function acceptCredential(response: Response): Promise<boolean> {
  if (!response.ok || disabled) return false;
  const data = await response.json();
  const expiresAt = Date.parse(data.expiresAt);
  if (disabled || typeof data.token !== "string" || !data.token || !(expiresAt > Date.now())) return false;
  credential = { token: data.token, expiresAt };
  window.dispatchEvent(new Event("client-window-renewed"));
  return true;
}
async function standaloneHandshake(): Promise<void> {
  const ticket = document.querySelector<HTMLMetaElement>('meta[name="cc-lease-ticket"]');
  const nonce = document.querySelector<HTMLMetaElement>('meta[name="cc-lease-nonce"]');
  if (ticket && nonce) {
    ticket.remove();
    nonce.remove();
    window.history.replaceState(null, "", "/");
    enteredStandalone = await acceptCredential(
      await fetch("/web-api/auth/router-exchange", {
        method: "POST",
        cache: "no-store",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ ticket: ticket.content, nonce: nonce.content }),
      }),
    );
  } else if (credential) {
    const renewed = await acceptCredential(
      await fetch("/web-api/auth/router-renew", {
        method: "POST",
        cache: "no-store",
        headers: { [HEADER]: credential.token },
      }),
    );
    if (!renewed) credential = null;
  }
}
export function embeddedParentOrigin(): string | null {
  if (window.parent === window) return null;
  try {
    const value = new URLSearchParams(window.location.search).get("routerOrigin");
    if (!value) return null;
    const url = new URL(value);
    if (url.origin !== value || !["https:", "http:"].includes(url.protocol)) return null;
    return url.origin;
  } catch { return null; }
}

export function embeddedSessionToken(): string | null {
  return credential && credential.expiresAt > Date.now() ? credential.token : null;
}

export function clearEmbeddedSession(): void {
  const token = credential?.token;
  credential = null;
  disabled = true;
  prompt = undefined;
  workspaceHandshake = undefined;
  if (token) void fetch("/web-api/auth/router-logout", {
    method: "POST", headers: { [HEADER]: token }, keepalive: true,
  }).catch(() => undefined);
}

export async function initializeEmbeddedAuth(): Promise<void> {
  if (window.parent === window && !disabled) {
    if (pending) return pending;
    const meta = (name:string) => document.querySelector<HTMLMetaElement>(`meta[name="cc-owner-${name}"]`);
    const value = meta("ticket");
    if (value) {
      const ticket=value.content;
      const nonce = meta("nonce")?.content;
      const intent = meta("prompt")?.content;
      value.remove();
      meta("nonce")?.remove();
      meta("prompt")?.remove();
      history.replaceState(null, "", "/");
      pending = (async () => {
        const ok = await acceptCredential(await fetch("/web-api/auth/router-exchange", {
          method: "POST", cache: "no-store", redirect: "error",
          headers: { "content-type": "application/json" }, body: JSON.stringify({ ticket, nonce }),
        }));
        if (ok) {
          ownerWindow = true;
          if (intent === "first" || intent === "password") prompt = intent;
        }
      })().finally(() => { pending = null; });
      return pending;
    }
    if (ownerWindow && credential && credential.expiresAt <= Date.now() + 30000) {
      pending = standaloneHandshake().finally(() => { pending = null; });
      return pending;
    }
  }
  if (window.parent === window && (standalone || document.querySelector('meta[name="cc-lease-ticket"]'))) {
    standalone = true;
    if (disabled || (credential && credential.expiresAt > Date.now() + 30_000)) return;
    if (!pending)
      pending = standaloneHandshake().finally(() => {
        pending = null;
      });
    return pending;
  }
  const origin = embeddedParentOrigin();
  if (!origin || typeof globalThis.crypto?.randomUUID !== "function" || disabled || (credential && credential.expiresAt > Date.now() + 30_000)) return;
  if (pending) return pending;
  if (!listenerInstalled) {
    listenerInstalled = true;
    window.addEventListener("message", (event) => {
      if (event.source !== window.parent || event.origin !== origin || event.data?.type !== "cc-client-login-reset") return;
      clearEmbeddedSession();
      window.dispatchEvent(new CustomEvent("tokenswitch-client-auth-expired"));
    });
  }
  pending = new Promise<void>((resolve) => {
    const nonce = crypto.randomUUID();
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      clearTimeout(timeout);
      window.removeEventListener("message", onMessage);
      resolve();
    };
    const onMessage = async (event: MessageEvent) => {
      if (event.source !== window.parent || event.origin !== origin
        || event.data?.type !== "cc-client-login-ticket" || event.data.nonce !== nonce) return;
      if (event.data.kind === "terminal") {
        const url = new URL(window.location.href);
        url.searchParams.set("view", "terminal");
        window.history.replaceState(null, "", url);
      }
      if (typeof event.data.ticket !== "string") { finish(); return; }
      try {
        const response = await fetch("/web-api/auth/router-exchange", {
          method: "POST", headers: { "content-type": "application/json" }, cache: "no-store",
          body: JSON.stringify({ ticket: event.data.ticket, nonce }),
        });
        if (!response.ok) { finish(); return; }
        const data = await response.json();
        if (!finished && !disabled && typeof data.token === "string" && Number.isFinite(Date.parse(data.expiresAt))) {
          credential = { token: data.token, expiresAt: Date.parse(data.expiresAt) };
          window.dispatchEvent(new Event("client-window-renewed"));
          workspaceHandshake = { nonce, origin };
        }
      } catch { /* A standalone Client login remains available. */ }
      finish();
    };
    const timeout = window.setTimeout(finish, 8_000);
    window.addEventListener("message", onMessage);
    window.parent.postMessage({ type: "cc-client-login-request", nonce, workspaceReady: true }, origin);
  }).finally(() => { pending = null; });
  return pending;
}

export async function embeddedAuthHeaders(): Promise<Record<string, string>> {
  await initializeEmbeddedAuth();
  const token = embeddedSessionToken();
  return token ? { [HEADER]: token } : {};
}

export async function renewEmbeddedSession(): Promise<boolean> {
  if (disabled || !credential) return false;
  if (standalone || ownerWindow) {
    if (!pending)
      pending = standaloneHandshake().finally(() => {
        pending = null;
      });
    await pending;
    return embeddedSessionToken() !== null;
  }
  credential = null;
  await initializeEmbeddedAuth();
  return embeddedSessionToken() !== null;
}
