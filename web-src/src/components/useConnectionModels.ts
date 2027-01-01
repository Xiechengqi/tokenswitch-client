import { useCallback, useEffect, useRef, useState } from "react";
import { providersApi, type ProviderBundleView } from "@/lib/api/providers";
import type { ConnectInfo } from "@/lib/api/share";
import { connectionAction, ConnectionActionError, type App, type ConnectionResult } from "@/lib/shareConnection";

type Catalog = {
  apps?: ConnectionResult["apps"];
  loading?: boolean;
  failure?: { status?: number };
};

// Router returns the whole share in one request. A local owner reads one saved surface at a time.
type Scope = "share" | App;

export function useConnectionModels(info: ConnectInfo, app: App, remote: boolean, bundle?: ProviderBundleView) {
  const [selected, setSelected] = useState<Partial<Record<App, string>>>({});
  const [catalogs, setCatalogs] = useState<Partial<Record<Scope, Catalog>>>({});
  const pending = useRef(new Map<Scope, AbortController>());
  const scope = remote ? "share" : app;
  const catalog = catalogs[scope];
  const surface = bundle?.surfaces[app];
  const cancel = useCallback(() => {
    for (const controller of pending.current.values()) controller.abort();
    pending.current.clear();
  }, []);
  useEffect(() => cancel, [cancel]);

  async function load(refresh = false) {
    if (pending.current.has(scope) || (catalog && !refresh)) return;
    const controller = new AbortController();
    pending.current.set(scope, controller);
    const update = (next: Catalog) => {
      if (!controller.signal.aborted) setCatalogs(prev => ({ ...prev, [scope]: next }));
    };
    update({ apps: catalog?.apps, loading: true });
    try {
      if (remote) {
        const result = await connectionAction(info, app, refresh ? "refresh" : "models", controller.signal);
        update({ apps: result.apps });
      } else if (surface?.runtime && surface.provider?.id) {
        const result = await providersApi.fetchSavedModels({
          app, providerId: surface.provider.id, providerRevision: surface.revision,
          runtimeFingerprint: surface.runtime.runtimeFingerprint,
        }, controller.signal);
        update({ apps: [{ app, state: result.stale ? "stale" : "ready", models: result.models.map(({ id }) => ({ id })) }] });
      } else {
        update({ apps: [] });
      }
    } catch (error) {
      const status = error instanceof ConnectionActionError ? error.status : undefined;
      update({ apps: catalog?.apps, failure: { status } });
    } finally {
      if (pending.current.get(scope) === controller) pending.current.delete(scope);
    }
  }

  return {
    value: selected[app],
    select: (value: string) => setSelected(prev => ({ ...prev, [app]: value })),
    catalog: catalog?.apps?.find(entry => entry.app === app),
    loaded: !!catalog,
    loading: !!catalog?.loading,
    failure: catalog?.failure,
    load,
    cancel,
  };
}
