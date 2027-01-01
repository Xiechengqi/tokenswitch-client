import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { providersApi, type ProviderBundleView } from "@/lib/api/providers";
import { shareApi } from "@/lib/api/share";
import { embeddedParentOrigin, embeddedSessionToken, initializeEmbeddedAuth } from "@/lib/embeddedAuth";
import { useManagedAccountsQuery } from "@/lib/query";
import { useIsTenant, useWorkspaceCommand } from "@/lib/workspaceScope";
import { familyById, isArchivedFamily, type CoreProviderApp, type ProviderFamilySpec } from "@/server/providerRegistry";
import { normalizeLanguage } from "@/i18n";
import { BundleModelPolicyFields, type ShareInterfaceState } from "./BundleModelPolicyFields";
import { useBundleModelCatalogs } from "./useBundleModelCatalogs";
import { bundleModelPolicySignature, editProviderBundleDraft } from "./bundleDraft";
import { firstBundleValidationIssue } from "./bundleValidation";
import { isRetiredBundle } from "./bundleCard";
import { bundleMarketText } from "./bundleMarketText";
import { bundleMarketConfirmation, BundleSaveUncertainError, prepareBundleProviderSave, reconcileBundleSaveDraft } from "./bundleSave";

const channel = "cc-share-model-policy-v1";
export function policyEmbedTarget() {
  const origin = embeddedParentOrigin();
  const query = new URLSearchParams(window.location.search);
  const bundleId = query.get("policyBundle");
  const shareId = query.get("policyShare");
  if (!origin || query.get("embed") !== "1" || !bundleId || !shareId) return null;
  return { origin, bundleId, shareId, interfaces: query.get("policyLayout") === "interfaces", language: normalizeLanguage(query.get("policyLocale") ?? undefined) };
}
type Target = NonNullable<ReturnType<typeof policyEmbedTarget>>;

function notify(target: Target, message: Record<string, unknown>) {
  window.parent.postMessage({ channel, shareId: target.shareId, bundleId: target.bundleId, ...message }, target.origin);
}

async function isBound(target: Target) {
  // The reference preview lists the Shares currently bound to this Bundle.
  const references = await providersApi.getBundleDeletePreview(target.bundleId);
  return references.bundleId === target.bundleId && references.shareIds.includes(target.shareId);
}

function readShareInterfaces(value: unknown, bundle: ProviderBundleView): ShareInterfaceState | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return;
  const apps: ShareInterfaceState = {};
  for (const [app, row] of Object.entries(value)) {
    if (app !== "claude" && app !== "codex" && app !== "gemini") return;
    const surface = bundle.surfaces[app];
    if (!surface || !row || row.providerId !== surface.provider.id || typeof row.enabled !== "boolean" ||
      typeof row.locked !== "boolean" || typeof row.providerDisabled !== "boolean") return;
    apps[app] = { providerId: row.providerId, enabled: row.enabled, locked: row.locked, providerDisabled: row.providerDisabled };
  }
  return Object.keys(apps).length ? apps : undefined;
}

export function EmbeddedModelPolicy({ target, authorized }: { target: Target; authorized: boolean }) {
  useLayoutEffect(() => {
    const root = document.documentElement;
    root.classList.add("embedded-model-policy");
    return () => root.classList.remove("embedded-model-policy");
  }, []);
  const { i18n } = useTranslation();
  const canWrite = useWorkspaceCommand("upsert_provider_bundle");
  const enabled = authorized && canWrite && !!embeddedSessionToken();
  const query = useQuery({
    queryKey: ["embedded-model-policy", target.shareId, target.bundleId],
    queryFn: async () => {
      const bundle = await providersApi.getBundle(target.bundleId);
      const family = familyById(bundle.familyId);
      if (bundle.id !== target.bundleId || !family || isArchivedFamily(bundle.familyId) || isRetiredBundle(bundle) || !await isBound(target)) return null;
      return { bundle, family };
    },
    enabled, retry: false, gcTime: 0, refetchOnWindowFocus: false, refetchOnReconnect: false,
  });
  useEffect(() => { void i18n.changeLanguage(target.language); }, [i18n, target.language]);
  useEffect(() => {
    if (!enabled || query.isError || query.data === null) notify(target, { type: "unavailable" });
  }, [enabled, query.isError, query.data, target]);
  if (!enabled || !query.data) return null;
  return <PolicyForm target={target} family={query.data.family} initial={query.data.bundle} />;
}

function PolicyForm({ target, family, initial }: { target: Target; family: ProviderFamilySpec; initial: ProviderBundleView }) {
  const { t } = useTranslation();
  const tenant = useIsTenant();
  const [bundle, setBundle] = useState(initial);
  const [baseline, setBaseline] = useState(() => editProviderBundleDraft(bundle));
  const [draft, setDraft] = useState(baseline);
  const [merging, setMerging] = useState(false);
  const [shareApps, setShareApps] = useState<ShareInterfaceState>();
  const [expandedApp, expand] = useState<CoreProviderApp | null>();
  useEffect(() => {
    if (!target.interfaces) return;
    const receive = (event: MessageEvent) => {
      const msg = event.data;
      if (event.source !== window.parent || event.origin !== target.origin || msg?.channel !== channel ||
        msg.shareId !== target.shareId || msg.bundleId !== target.bundleId || msg.type !== "interfaces") return;
      const next = readShareInterfaces(msg.apps, bundle);
      setShareApps(next);
      if (!next) notify(target, { type: "unavailable" });
    };
    window.addEventListener("message", receive);
    notify(target, { type: "requestInterfaces" });
    return () => window.removeEventListener("message", receive);
  }, [target, bundle]);
  const accounts = useManagedAccountsQuery();
  const catalogs = useBundleModelCatalogs(family, draft, bundle, accounts.data, true);
  const dirty = bundleModelPolicySignature(draft) !== bundleModelPolicySignature(baseline);
  const validation = dirty ? firstBundleValidationIssue(draft) : null;
  const error = validation ? t("providerBundle.validation." + validation.code, {
    defaultValue: validation.message, app: validation.surface,
  }) : null;
  const container = useRef<HTMLFieldSetElement>(null);
  const pending = useRef(false);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const [saving, setSaving] = useState(false);
  const layoutReady = !target.interfaces || Boolean(shareApps);
  const valid = !validation && !merging;

  useLayoutEffect(() => {
    if (!layoutReady) return;
    const element = container.current!;
    // Model catalog menus are portaled outside the fields. Leave room for their options.
    let menu: HTMLElement | null;
    let detail: HTMLElement | null;
    const report = () => {
      const fieldsHeight = element.getBoundingClientRect().height;
      const menuHeight = menu ? menu.offsetHeight + 8 : 0;
      // A single-interface form can be shorter than one readable line of help.
      const minimum = detail ? 136 : 0;
      notify(target, {
        type: "state", layout: target.interfaces ? "interfaces" : undefined, dirty, valid, review: true,
        height: Math.ceil(Math.max(minimum, fieldsHeight + menuHeight)),
      });
    };
    const sizes = new ResizeObserver(report);
    const observe = () => {
      detail = document.querySelector("[data-policy-detail]");
      menu = Array.from(document.querySelectorAll<HTMLElement>("[data-radix-popper-content-wrapper]"))
        .find((wrapper) => !wrapper.querySelector("[data-policy-detail]")) ?? null;
      sizes.disconnect();
      sizes.observe(element);
      if (menu) sizes.observe(menu);
      report();
    };
    observe();
    const portals = new MutationObserver(observe);
    portals.observe(document.body, { childList: true });
    return () => { portals.disconnect(); sizes.disconnect(); };
  }, [target, dirty, valid, layoutReady]);

  useEffect(() => {
    const review = async (closing: unknown) => {
      if (tenant || !layoutReady || !embeddedSessionToken() || !Array.isArray(closing)) return;
      const share = (await shareApi.list()).find(({ id }) => id === target.shareId);
      if (!share?.marketSale?.affectedBuyers || !embeddedSessionToken()) return;
      const bound = bundle.enabledApps.filter((app) => closing.includes(app) &&
        share.bindings[app] && share.bindings[app] === bundle.surfaces[app]?.provider.id);
      const market = bundleMarketConfirmation(baseline, draft, share, bound);
      return market && bundleMarketText(market, t);
    };
    const receive = async (event: MessageEvent) => {
      const msg = event.data;
      if (event.source !== window.parent || event.origin !== target.origin || msg?.channel !== channel
        || msg.shareId !== target.shareId || msg.bundleId !== target.bundleId || typeof msg.requestId !== "string") return;
      if (msg.type === "review") {
        const notice = await review(msg.closing).catch(() => undefined);
        if (mounted.current) notify(target, { type: "review", requestId: msg.requestId, ...(notice && { notice }) });
        return;
      }
      if (msg.type !== "save" || pending.current) return;
      pending.current = true;
      setSaving(true);
      try {
        if (error) throw new Error(error);
        await initializeEmbeddedAuth();
        if (merging || !layoutReady || !embeddedSessionToken()) throw new Error(t("providerBundle.policyUnavailable"));
        const bound = await isBound(target);
        if (!bound || !mounted.current || !embeddedSessionToken()) {
          throw new Error(t("providerBundle.policyUnavailable"));
        }
        if (dirty) {
          const result = await prepareBundleProviderSave(draft, bundle).catch((failure: unknown) => {
            if (failure instanceof BundleSaveUncertainError && failure.latest
              && failure.latest.revision === bundle.revision + 1 && reconcileBundleSaveDraft(draft, failure.latest)) {
              return { kind: "saved" as const, bundle: failure.latest };
            }
            throw failure;
          });
          if (result.kind !== "saved") throw new Error(t("providerBundle.policyUnavailable"));
          setBundle(result.bundle);
          const savedDraft = editProviderBundleDraft(result.bundle);
          setBaseline(savedDraft);
          setDraft(savedDraft);
        }
        notify(target, { type: "result", requestId: msg.requestId, ok: true });
      } catch (reason) {
        notify(target, { type: "result", requestId: msg.requestId, ok: false,
          message: reason instanceof Error ? reason.message : t("common.error") });
      } finally {
        pending.current = false;
        if (mounted.current) setSaving(false);
      }
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [target, dirty, draft, baseline, bundle, error, merging, layoutReady, tenant, t]);

  return <fieldset ref={container} disabled={saving} className="m-0 min-w-0 space-y-2 border-0 bg-background p-1">
    <BundleModelPolicyFields family={family} draft={draft} setDraft={setDraft} validation={validation} catalogs={catalogs}
      merging={merging} onMergeChange={setMerging} shareApps={shareApps}
      expandedApp={expandedApp === undefined ? draft.surfaces.find((s) => !shareApps || shareApps[s.app])?.app ?? null : expandedApp}
      onExpandApp={expand} onShareToggle={(app, enabled) => {
        const row = shareApps?.[app];
        if (row && !row.locked) notify(target, { type: "setInterface", app, providerId: row.providerId, enabled });
      }} />
    {error && !validation?.quiet && <p role="alert" className="text-sm text-destructive">{error}</p>}
  </fieldset>;
}
