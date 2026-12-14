import { reportTenantProvider } from "@/lib/embeddedAuth";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { ShareRecord } from "@/lib/api/share";
import { getProviderSharePhase } from "@/utils/shareUtils";

// Only use the Router origin advertised by the tenant gate. The iframe URL
// can contain caller-supplied parameters and is not a trusted source of links.
export function tenantRouterOrigin(openUrl: unknown, leaseId: string) {
  if (typeof openUrl !== "string") return null;
  try {
    const url = new URL(openUrl);
    if (!["https:", "http:"].includes(url.protocol) || url.username || url.password ||
        url.pathname !== "/client-market/leases/" + encodeURIComponent(leaseId) + "/open") return null;
    return url.origin;
  } catch { return null; }
}

export function TenantSetup({ leaseId, bundles, shares, add, configure }: {
  leaseId: string;
  bundles: ProviderBundleView[];
  shares: ShareRecord[];
  add: () => void;
  configure: (bundle: ProviderBundleView) => void;
}) {
  const { t } = useTranslation();
  const key = "tenant-guide:" + leaseId;
  const [open, setOpen] = useState(() => {
    try { return localStorage.getItem(key) !== "closed"; } catch { return true; }
  });
  const [router, setRouter] = useState<string | null>(null);
  const active = shares.filter(s => getProviderSharePhase(s) === "sharing");
  const step = active.length ? 3 : bundles.length ? 2 : 1;

  useEffect(() => {
    if (bundles.length) reportTenantProvider(leaseId);
  }, [bundles.length, leaseId]);

  useEffect(() => {
    if (!open || step !== 3) return;
    const controller = new AbortController();
    fetch("/web-api/auth/methods", { signal: controller.signal, cache: "no-store" })
      .then(res => res.ok ? res.json() : null)
      .then(data => {
        if (!controller.signal.aborted && data?.workspaceRole === "tenant")
          setRouter(tenantRouterOrigin(data.openUrl, leaseId));
      }).catch(() => { /* Keep the manual path available. */ });
    return () => controller.abort();
  }, [open, step, leaseId]);

  return (
    <details className="mb-4 rounded-xl border bg-muted/30 p-4 text-sm" open={open}
      onToggle={event => {
        const next = event.currentTarget.open;
        setOpen(next);
        try { localStorage.setItem(key, next ? "open" : "closed"); } catch { /* optional */ }
      }}>
      <summary className="cursor-pointer font-semibold">{t("tenantSetup.title")} · {step}/3</summary>
      <ol className="my-3 list-inside list-decimal space-y-1 text-muted-foreground">
        {["account", "share", "connect"].map((item, index) =>
          <li key={item} className={index + 1 === step ? "font-medium text-foreground" : ""}>
            {t("tenantSetup." + item)}
          </li>)}
      </ol>
      <div className="flex flex-wrap gap-2">
        {step === 1 && <Button variant="outline" onClick={add}>{t("tenantSetup.add")}</Button>}
        {step === 2 && bundles.map(bundle =>
          <Button key={bundle.id} variant="outline" className="max-w-full" onClick={() => configure(bundle)}>
            <span className="truncate">{bundle.name}</span> · {t("tenantSetup.configure")}
          </Button>)}
        {step === 3 && (!router ? <p>{t("tenantSetup.fallback")}</p> : active.map(share => {
          const params = new URLSearchParams({ tab: "mine", focusKind: "share", focusId: share.id, action: "connect" });
          return share.routerSync && share.routerSync.status !== "synced"
            ? <p key={share.id}>{share.name} · {t("tenantSetup.sync")}</p>
            : <Button key={share.id} asChild variant="outline" className="max-w-full">
                <a href={router + "/?" + params} target="_blank" rel="noopener noreferrer">
                  <span className="truncate">{share.name}</span> · {t("tenantSetup.api")}
                </a>
              </Button>;
        }))}
      </div>
    </details>
  );
}
