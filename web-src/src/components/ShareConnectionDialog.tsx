import type { ReactNode } from "react";
import type { ProviderBundleView } from "@/lib/api/providers";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Copy, Eye, EyeOff, Share2, X } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { copyText } from "@/lib/clipboard";
import { useShareConnectInfoQuery } from "@/lib/query/share";
import { isRemoteWebMode } from "@/lib/api/auth";
import { useIsTenant } from "@/lib/workspaceScope";
import type { ConnectInfo, ShareRecord } from "@/lib/api/share";
import {
  canConnect,
  configuration,
  connectionAction,
  ConnectionActionError,
  shareLink,
  type ConnectionResult,
  type Snippet,
} from "@/lib/shareConnection";

type Task = "show" | "copy" | "shell" | "curl" | "test" | "models" | "refresh";

export function ShareConnectionDialog({
  share,
  bundle,
  diagnostics,
  diagnose,
  close,
}: {
  share: ShareRecord;
  bundle?: ProviderBundleView;
  diagnostics?: ReactNode;
  diagnose?: boolean;
  close: () => void;
}) {
  const { t } = useTranslation();
  const enabled = canConnect(share);
  const query = useShareConnectInfoQuery(share.id, enabled, share.configRevision);
  const info = query.data;
  const [selected, setSelected] = useState<string>();
  const snippet = info?.snippets.find((s) => s.app === selected) ?? info?.snippets[0];
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) close();
      }}
    >
      <DialogContent className="w-[calc(100%-1rem)] max-w-xl rounded-lg">
        <DialogHeader className="relative pr-14">
          <DialogTitle className="break-all">
            {bundle?.name ?? t("connection.connect")} · {share.subdomain}
          </DialogTitle>
          <DialogDescription>
            {t(share.freeAccess ? "connection.public" : "connection.private")}
          </DialogDescription>
          <DialogClose asChild>
            <Button
              type="button"
              size="icon"
              variant="ghost"
              className="absolute right-2 top-2"
              aria-label={t("common.close")}
            >
              <X className="size-4" />
            </Button>
          </DialogClose>
        </DialogHeader>
        <div className="min-w-0 space-y-4 overflow-y-auto p-5 text-sm">
          {!enabled ||
          query.isError ||
          (info && (info.shareId !== share.id || info.subdomain !== share.subdomain || !snippet)) ? (
            <>
              <p role="alert">{t("connection.unavailable")}</p>
              {diagnostics}
            </>
          ) : !info || !snippet ? (
            t("common.loading")
          ) : (
            <>
              {info.snippets.length > 1 && (
                <div className="flex flex-wrap gap-2">
                  {info.snippets.map((s) => (
                    <Button
                      key={s.app}
                      size="sm"
                      variant={snippet.app === s.app ? "secondary" : "outline"}
                      aria-pressed={snippet.app === s.app}
                      onClick={() => setSelected(s.app)}
                    >
                      {s.app}
                    </Button>
                  ))}
                </div>
              )}
              <ConnectionPanel
                key={JSON.stringify([share.id, share.configRevision, info.subdomain, snippet.app, bundle?.revision])}
                bundle={bundle}
                diagnostics={diagnostics}
                diagnose={diagnose}
                info={info}
                snippet={snippet}
                close={close}
              />
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function ConnectionPanel({
  bundle,
  diagnostics,
  diagnose,
  info,
  snippet,
  close,
}: {
  info: ConnectInfo;
  bundle?: ProviderBundleView;
  diagnostics?: ReactNode;
  diagnose?: boolean;
  snippet: Snippet;
  close: () => void;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [key, setKey] = useState("");
  const [shareScoped, setShareScoped] = useState(false);
  const [error, setError] = useState("");
  const [test, setTest] = useState<ConnectionResult>();
  const [catalog, setCatalog] = useState<NonNullable<ConnectionResult["apps"]>[number]>();
  const [tab, setTab] = useState<"setup" | "test" | "models">(diagnose ? "test" : "setup");
  const [search, setSearch] = useState("");
  const filter = search.trim().toLowerCase();
  const models = catalog?.models.filter((m) => m.id.toLowerCase().includes(filter));
  const resource = bundle?.surfaces[snippet.app];
  const policy = resource?.runtime?.modelPolicy;
  const manualZen = bundle?.familyId === "family.opencode_zen" && policy?.mode === "passthrough"
    && !resource?.runtime?.testModel && (snippet.app === "claude" || snippet.app === "codex");
  const [choices, setChoices] = useState<ConnectionResult["choices"]>();
  const [listError, setListError] = useState<number>();
  const [choiceId, setChoiceId] = useState("");
  const [reload, setReload] = useState(0);
  const choice = choices?.find((item) => item.id === choiceId);
  const charge = t(manualZen ? "connection.zenTestHint" : "connection.charge");
  const [format, setFormat] = useState<"shell" | "curl" | "toml">("shell");
  const request = useRef<AbortController | null>(null);
  // A rented host must never receive either party's personal key.
  const tenant = useIsTenant();
  const remote = isRemoteWebMode() && !tenant;
  const config = configuration(info, snippet);
  useEffect(() => {
    const changed = (event: StorageEvent) => {
      if (!event.key || event.key === "tokenswitch_router_auth_v2") close();
    };
    window.addEventListener("storage", changed);
    window.addEventListener("tokenswitch-client-auth-expired", close);
    return () => {
      window.removeEventListener("storage", changed);
      window.removeEventListener("tokenswitch-client-auth-expired", close);
    };
  }, [close]);
  useEffect(() => () => request.current?.abort(), []);
  useEffect(() => {
    if (!remote || !manualZen || tab !== "test") return;
    const controller = new AbortController();
    setError("");
    setListError(undefined);
    setChoices(undefined);
    setChoiceId("");
    setTest(undefined);
    connectionAction(info, snippet.app, "zenTestProbes", controller.signal)
      .then((data) => {
        if (controller.signal.aborted) return;
        const valid = data.providerId === resource?.provider.id && Array.isArray(data.choices)
          && data.choices.length <= 512 && data.choices.every((item) =>
            /^[a-f0-9]{64}$/.test(item.id) && typeof item.probe?.requestedModel === "string"
            && /^[a-zA-Z0-9_.:/-]{1,256}$/.test(item.probe.requestedModel));
        setChoices(valid ? data.choices : []);
      })
      .catch((error) => {
        if (controller.signal.aborted) return;
        if (error instanceof ConnectionActionError) setListError(error.status);
        setChoices([]);
      });
    return () => controller.abort();
  }, [remote, manualZen, tab, info, snippet.app, resource?.provider.id, reload]);
  useEffect(() => {
    if (!key) return;
    const hide = () => setKey("");
    const timer = window.setTimeout(hide, 30000);
    window.addEventListener("blur", hide);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("blur", hide);
    };
  }, [key]);
  async function copy(text: string) {
    try {
      await copyText(text);
      toast.success(t("connection.copied"));
    } catch {
      setError(t("connection.copyFailed"));
    }
  }

  function selectTab(next: typeof tab) {
    setTab(next);
    setKey("");
    setError("");
    if (next === "models" && !catalog) void run("models");
  }

  async function run(next: Task) {
    if (busy || (next === "test" && manualZen && !choice)) return;
    setBusy(true);
    setError("");
    if (next === "test") setTest(undefined);
    const controller = new AbortController();
    request.current = controller;
    try {
      const action = next === "models" || next === "refresh" || next === "test" ? next : "key";
      const data = await connectionAction(info, snippet.app, action, controller.signal,
        action === "test" && manualZen ? choice?.id : undefined);
      if (action === "key") setShareScoped(data.shareScoped === true);
      if (action === "test") setTest(data);
      else if (action !== "key")
        setCatalog(
          data.apps?.find((a) => a.app === snippet.app) ?? {
            app: snippet.app,
            state: "pending",
            models: [],
          },
        );
      else if (!data.apiToken) setError(t("connection.unavailable"));
      else if (next === "show") setKey(data.apiToken);
      else if (next === "shell" || next === "curl")
        await copy(configuration(info, snippet, data.apiToken)[next]);
      else await copy(data.apiToken);
    } catch (error) {
      if (controller.signal.aborted) return;
      const status = error instanceof ConnectionActionError ? error.status : undefined;
      if (next === "test" && manualZen && (status === 403 || status === 409)) {
        setChoiceId("");
        setListError(status);
        setChoices([]);
      } else {
        setError(t("connection.unavailable") + (status ? " · HTTP " + status : ""));
      }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  const copyButton = (label: string, action: () => void) => (
    <Button
      size="icon"
      variant="ghost"
      className="shrink-0"
      title={label}
      aria-label={label}
      disabled={busy}
      onClick={action}
    >
      <Copy className="size-4" />
    </Button>
  );
  return (
    <>
      {remote && (
        <div className="flex flex-wrap gap-1 border-t pt-3">
          {(["setup", "models", "test"] as const).map((item) => (
            <Button
              key={item}
              size="sm"
              variant={item === tab ? "secondary" : "ghost"}
              aria-pressed={tab === item}
              disabled={busy}
              onClick={() => selectTab(item)}
            >
              {t(item === "test" ? "bundleActions.diagnostics" : "connection." + item)}
            </Button>
          ))}
        </div>
      )}
      {(!remote || tab === "setup") && (
        <>
          <div>
            <strong>API Base URL · {snippet.title}</strong>
            <div className="flex items-center gap-1 rounded-lg bg-muted/50 pl-3">
              <code className="min-w-0 flex-1 break-all">{config.base}</code>
              {copyButton(t("common.copy") + " API URL", () => void copy(config.base))}
            </div>
          </div>
          <div className="flex justify-end">
            <Button size="sm" variant="outline" onClick={() => void copy(shareLink(info))}>
              <Share2 className="size-4" />
              {t("connection.link")}
            </Button>
          </div>
        </>
      )}
      {remote ? (
        <>
          {tab === "setup" && (
            <div>
              <strong>{t("connection.myKey")}</strong>
              <div className="flex items-center rounded-lg bg-muted/50 pl-3">
                <code className="min-w-0 flex-1 break-all">{key || "••••••••••••••••"}</code>
                <Button
                  size="icon"
                  variant="ghost"
                  disabled={busy}
                  aria-label={t(key ? "connection.hide" : "connection.show")}
                  onClick={() => (key ? setKey("") : void run("show"))}
                >
                  {key ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                </Button>
                {copyButton(t("common.copy") + " API Key", () => void run("copy"))}
              </div>
              <p className="mt-1 text-xs text-muted-foreground">{t(shareScoped ? "connection.shareSecret" : "connection.secret")}</p>
            </div>
          )}
          {error && (
            <p role="alert" className="text-destructive">
              {error}
            </p>
          )}
          {tab === "setup" && (
            <>
              <div className="flex flex-wrap gap-1">
                {(["shell", "toml", "curl"] as const).map(
                  (f) =>
                    config[f] && (
                      <Button
                        key={f}
                        size="sm"
                        variant={format === f ? "secondary" : "ghost"}
                        aria-pressed={format === f}
                        onClick={() => setFormat(f)}
                      >
                        {f === "shell" ? t("connection.shell") : f === "toml" ? "config.toml" : "cURL"}
                      </Button>
                    ),
                )}
              </div>
              {format === "toml" && config.toml && (
                <div>
                  <div className="flex items-center justify-between">
                    ~/.codex/config.toml{" "}
                    {copyButton(t("common.copy") + " TOML", () => void copy(config.toml!))}
                  </div>
                  <pre className="whitespace-pre-wrap break-all rounded-lg bg-muted/50 p-3 text-xs">
                    {config.toml}
                  </pre>
                </div>
              )}
              {(["shell", "curl"] as const).map(
                (item) =>
                  format === item && (
                    <div key={item}>
                      <div className="flex items-center justify-between">
                        {item === "shell" ? t("connection.shell") : "curl · /v1/models"}
                        <Button variant="outline" size="sm" disabled={busy} onClick={() => void run(item)}>
                          {t("connection.withKey")}
                        </Button>
                      </div>
                      <pre className="mt-2 whitespace-pre-wrap break-all rounded-lg bg-muted/50 p-3 text-xs">
                        {config[item]}
                      </pre>
                    </div>
                  ),
              )}
              <Button
                variant="outline"
                disabled={busy}
                title={charge}
                onClick={() => {
                  selectTab("test");
                  if (!manualZen) void run("test");
                }}
              >
                {t("connection.test")}
              </Button>
              <p className="text-xs text-muted-foreground">{charge}</p>
            </>
          )}
          {tab === "test" && (
            <div className="space-y-2">
              <strong>Share · {t("connection.test")}</strong>
              <p>Router → Client → {bundle?.name ?? info.subdomain}</p>
              <p>{charge}</p>
              {manualZen && (
                <div className="grid min-w-0 gap-2">
                  {choices === undefined ? <p role="status">{t("common.loading")}</p> : choices.length ? (
                    <label className="grid gap-1">
                      {t("providerBundle.testModel")}
                      <select
                        className="h-9 w-full min-w-0 rounded-md border border-input bg-background px-2 text-sm"
                        value={choiceId}
                        disabled={busy}
                        onChange={(event) => { setChoiceId(event.target.value); setError(""); setTest(undefined); }}
                      >
                        <option value="" disabled>{t("connection.zenChoose")}</option>
                        {choices.map(({ id, probe }) => <option key={id} value={id}>{probe.requestedModel}</option>)}
                      </select>
                    </label>
                  ) : (
                    <p role="alert">
                      {t(listError && listError !== 409 ? "connection.unavailable" : "connection.zenUnavailable")}
                      {listError && " · HTTP " + listError}
                    </p>
                  )}
                  <Button variant="outline" size="sm" disabled={busy || !choices}
                    onClick={() => setReload((n) => n + 1)}>{t("connection.refresh")}</Button>
                </div>
              )}
              <Button variant="outline" disabled={busy || (manualZen && !choice)} onClick={() => void run("test")}>
                {busy ? t("common.loading") : t("connection.start")}
              </Button>
              {test && (
                <p role="status">
                  {t(test.success ? "connection.ok" : "connection.failed")} · {test.durationMs} ms{" "}
                  {test.status && "· HTTP " + test.status} {test.failure}
                </p>
              )}
              {diagnostics && (
                <details open={diagnose} className="border-t pt-3">
                  <summary className="cursor-pointer font-medium">{t("bundleActions.upstream")}</summary>
                  {diagnostics}
                </details>
              )}
            </div>
          )}
          {tab === "models" && (
            <div className="space-y-2">
              {policy?.mode === "single" && (
                <p className="break-all">
                  {t("providerBundle.modelSingle")} → {policy.upstreamModel}
                </p>
              )}
              <Input
                aria-label={t("bundleActions.search")}
                placeholder={t("bundleActions.search")}
                value={search}
                onChange={(event) => setSearch(event.target.value)}
              />
              <Button size="sm" variant="outline" disabled={busy} onClick={() => void run("refresh")}>
                {t("connection.refresh")}
              </Button>
              {catalog?.state === "stale" && <p>{t("connection.stale")}</p>}
              {!!catalog?.models.length && !models?.length && <p>{t("bundleActions.noMatch")}</p>}
              {models?.map(({ id }) => (
                <div key={id} className="flex items-center justify-between gap-2 border-b">
                  <code className="break-all">{id}</code>
                  {copyButton(t("common.copy") + " " + id, () => void copy(id))}
                </div>
              ))}
              {!catalog?.models.length && <p>{t(busy ? "common.loading" : "connection.empty")}</p>}
            </div>
          )}
        </>
      ) : (
        <div className="space-y-2">
          {diagnostics}
          <p>{t(tenant ? "connection.tenant" : "connection.remote")}</p>
          <Button asChild variant="outline">
            <a href={shareLink(info)} target="_blank" rel="noopener noreferrer">
              Router · {t("connection.connect")}
            </a>
          </Button>
        </div>
      )}
    </>
  );
}
