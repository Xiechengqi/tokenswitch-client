import type { ProviderResource } from "./providers";
import { invokeCommand } from "@/lib/runtime";

type Status = { at: number; status: string };
export interface LocalPeriod {
  tokens: number;
  requests: number;
  pricedRequests: number;
  unpricedRecords: number;
  missingUsage: number;
  estimatedUsd: number | null;
}
export interface NamedResource {
  name: string | null;
  id: string;
  createdAt?: number | null;
}
export interface Discovery {
  organization: NamedResource;
  projects: NamedResource[];
  challenge: string;
}
type Total = { usd: number; count: number; tokens: number };
export type Report = { today?: Total; month?: Total; error?: string };
export type Cost = Report & {
  limitUsd?: number;
  remainingUsd?: number;
  limitStatus: "enforcing" | "inactive" | "none" | "unknown";
};
export interface Billing {
  asOf: number;
  organization: NamedResource;
  project: NamedResource;
  key: NamedResource & {
    owner: string | null;
    ownerType: string;
    ownerAccess: string;
    status: string;
    expiresAt: number | null;
    lastUsedAt: number | null;
  };
  projectRates: Array<{ model: string; tokens: number | null; requests: number | null; images: number | null }> | null;
  costs: Record<"key" | "project" | "organization", Cost>;
  usage: Record<"completions" | "images" | "searches", Report>;
}
export type ProbeKind = "text" | "function" | "structured";
export type ProbeResult = { verified: boolean; httpStatus: number; elapsedMs: number; tokens: number | null };
export type FeatureAccess = Record<"audio" | "video" | "persistent" | "background", boolean>;
export interface AccountView {
  capabilities?: {
    model: string; permitted: boolean; fixed: boolean; efforts: string[];
    features: { context: number; output: number; structured: boolean } | null;
  };
  policy?: { revision: string; rows: Array<{ scope: string; share: string; email: string; allow: FeatureAccess }> };
  signals: {
    catalog: (Status & { count: number | null; visible: boolean | null; model: string }) | null;
    inference: Status | null;
    billing: Status | null;
    organizationHint: string | null;
    models: Array<{
      model: string;
      at: number;
      processingMs: number | null;
      limits: Array<{
        kind: "requests" | "tokens" | "project-tokens";
        remaining: number | null;
        limit: number | null;
        resetAt: number | null;
      }>;
    }>;
  };
  local: { today: LocalPeriod; month: LocalPeriod } | null;
  enabled: boolean;
  official: { lastAttempt: number | null; lastError: string | null; data: Billing | null } | null;
}

export type Action = "probe" | "policy" | "status" | "catalog" | "prepare" | "discover" | "keys" | "bind" | "disable" | "sync";
type Selection = {
  probe?: { model: string; kind: ProbeKind; confirmCharge: true };
  policy?: { revision: string; scope: string; allow: FeatureAccess };
  challenge?: string; ciphertext?: string; projectId?: string; keyId?: string };

export function accountAction<T = void>(
  resource: ProviderResource, action: Action, input: Selection = {}, signal?: AbortSignal,
) {
  return invokeCommand<T>("openai_api_account", {
    providerId: resource.provider.id,
    providerRevision: resource.revision,
    runtimeFingerprint: resource.runtime?.runtimeFingerprint,
    action, ...input,
  }, { cache: "no-store", signal });
}

// The cleartext is never passed to invokeCommand, query state, settings or storage.
export async function discoverBilling(resource: ProviderResource, secret: string): Promise<Discovery> {
  if (!globalThis.crypto?.subtle) throw new Error("secure_context");
  const { publicKey, challenge } = await accountAction<{ publicKey: string; challenge: string }>(resource, "prepare");
  const key = await crypto.subtle.importKey(
    "spki", Uint8Array.from(atob(publicKey), c => c.charCodeAt(0)),
    { name: "RSA-OAEP", hash: "SHA-256" }, false, ["encrypt"],
  );
  const bytes = new TextEncoder().encode(secret.trim());
  try {
    const payload = await crypto.subtle.encrypt(
      { name: "RSA-OAEP", label: new TextEncoder().encode(challenge) }, key, bytes,
    );
    const ciphertext = btoa(String.fromCharCode(...new Uint8Array(payload)));
    const result = await accountAction<Omit<Discovery, "challenge">>(resource, "discover", { challenge, ciphertext });
    return { ...result, challenge };
  } finally {
    bytes.fill(0);
  }
}
