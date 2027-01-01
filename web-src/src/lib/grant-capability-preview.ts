import { OPERATION_LABELS, SHARE_OPERATIONS, type CapabilityConsent, type ShareOperation } from "./share-capabilities";
import type { ShareUserGrantMap, ShareUserPolicy } from "./api/share";
import i18n from "@/i18n";

export type CodexBilling = {
  app: string;
  binding: string;
  status: "ready" | "upgrade" | "container" | "price" | "verification";
  routes: string[];
  boundedDefaults?: boolean;
  storeScope?: string;
  imagePrices?: {
    surface: "images" | "images-bridge" | "http" | "ws";
    model: string;
    variant: string;
    status: "price" | "verification" | "ready";
  }[];
};
function validCodexBilling(rows: CodexBilling[] | undefined) {
  return rows === undefined || Array.isArray(rows) && rows.length <= 3 && rows.every(row =>
    row && typeof row.app === "string" && typeof row.binding === "string" && /^[a-f0-9]{64}$/.test(row.binding)
    && ["ready", "upgrade", "container", "price", "verification"].includes(row.status)
    && (row.boundedDefaults === undefined || typeof row.boundedDefaults === "boolean")
    && (row.storeScope === undefined || typeof row.storeScope === "string" && /^[a-f0-9]{32}$/.test(row.storeScope))
    && (row.imagePrices === undefined || Array.isArray(row.imagePrices) && row.imagePrices.length <= 16 && row.imagePrices.every(item =>
      item && ["images", "images-bridge", "http", "ws"].includes(item.surface)
      && typeof item.model === "string" && item.model.length <= 256
      && ["1024x1024/medium","high/plain","high/mask","low/plain","low/mask"].includes(item.variant)
      && ["ready","price","verification"].includes(item.status)))
    && Array.isArray(row.routes) && row.routes.length <= 32 && row.routes.every(route => typeof route === "string"));
}

export type GrantCapabilityEdit = { operations: ShareOperation[]; reconfirm?: ShareOperation[]; expectedRevision: number };
type QuotaEdits = Record<string, { expectedRevision: number; policy: ShareUserPolicy | null }>;
export type GrantPreviewInput = {
  expectedConfigRevision: number;
  subject?: string;
  grantCapabilityEdits: Record<string, GrantCapabilityEdit>;
  userGrantEdits?: QuotaEdits;
  shareTokenLimit?: number;
};
export type GrantPreview = {
  displayVersion: 3;
  shareId: string;
  configRevision: number;
  subject?: string;
  ready: boolean;
  unavailable: boolean;
  rows: { operation: ShareOperation; availableApps?: string[]; available: boolean; selected: boolean; needsReconfirm: boolean; usdAvailable?: boolean; codexBilling?: CodexBilling[] }[];
  requiredAcknowledgements?: { condition: string; scope: string; operation: ShareOperation }[];
  previewCredential?: string;
  expiresAt?: number;
};

export function parseGrantPreview(raw: unknown, shareId: string, input: GrantPreviewInput): GrantPreview {
  const preview = raw as GrantPreview;
  if (!preview || preview.displayVersion !== 3 || preview.shareId !== shareId
    || preview.configRevision !== input.expectedConfigRevision || preview.subject !== input.subject
    || typeof preview.ready !== "boolean" || typeof preview.unavailable !== "boolean"
    || !Array.isArray(preview.rows) || preview.rows.length > SHARE_OPERATIONS.length
    || preview.rows.some(row => !row || !SHARE_OPERATIONS.includes(row.operation)
      || row.availableApps !== undefined && (!Array.isArray(row.availableApps) || row.availableApps.length > 3
        || row.availableApps.some(app => !["claude", "codex", "gemini"].includes(app)))
      || typeof row.available !== "boolean" || typeof row.selected !== "boolean" || typeof row.needsReconfirm !== "boolean" || row.usdAvailable !== undefined && typeof row.usdAvailable !== "boolean" || !validCodexBilling(row.codexBilling))
    || preview.requiredAcknowledgements && (!Array.isArray(preview.requiredAcknowledgements)
      || preview.requiredAcknowledgements.some(a => !a || typeof a.scope !== "string" || typeof a.condition !== "string"
        || !SHARE_OPERATIONS.includes(a.operation)))) {
    throw new Error("CAPABILITY_STATE_CHANGED");
  }
  return preview;
}

export function grantQuotaTerms(policy: ShareUserPolicy): ShareUserPolicy {
  const { allowedOperations: _operations, valueQuota, ...terms } = policy;
  return { ...terms, ...(valueQuota ? { valueQuota: { ...valueQuota, unpricedUsage: "reject" } } : {}) };
}

export function grantCapabilityEdits(saved: ShareUserGrantMap, drafts: ShareUserGrantMap) {
  const edits: Record<string, GrantCapabilityEdit> = {};
  for (const [email, grant] of Object.entries(drafts)) {
    if (grant.active === false || grant.role?.startsWith("token_market") || grant.manager === "routerShareMarket") continue;
    const previous = saved[email];
    const old = previous?.active !== false && previous?.manager !== "routerShareMarket"
      ? previous?.policy.allowedOperations ?? [] : [];
    const operations = [...(grant.policy.allowedOperations ?? [])].sort();
    const reconfirm = grant.reconfirmOperations?.filter(op => operations.includes(op));
    if (!reconfirm?.length && operations.length === old.length && operations.every(op => old.includes(op))) continue;
    edits[email] = { operations, expectedRevision: previous?.revision ?? 0, ...(reconfirm?.length ? { reconfirm } : {}) };
  }
  return edits;
}

export class GrantReviewCancelled extends Error {
  constructor() { super("Permission review cancelled"); }
}

export function grantMediaOperationLabel(operation: ShareOperation): string {
  return i18n.t(`share.grantMedia.operations.${operation.replace(".", "_")}`, {
    defaultValue: OPERATION_LABELS[operation]?.[1] ?? operation,
  });
}

export function confirmGrantPreview(preview: GrantPreview): CapabilityConsent {
  if (!preview.ready || !preview.previewCredential || !preview.expiresAt || preview.expiresAt <= Date.now()) {
    throw new Error(i18n.t("share.grantMedia.expired"));
  }
  const acknowledgements = preview.requiredAcknowledgements ?? [];
  if (acknowledgements.length) {
    const lines = Array.from(new Set(acknowledgements.map(a => `${a.scope} · ${grantMediaOperationLabel(a.operation)}`)));
    const message = i18n.t("share.grantMedia.confirmTokenGap");
    if (!window.confirm(message + "\n\n" + lines.join("\n"))) throw new GrantReviewCancelled();
  }
  return { credential: preview.previewCredential, acceptUncovered: acknowledgements.map(a => a.condition) };
}
