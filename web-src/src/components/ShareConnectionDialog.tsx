import { EditableModelInput } from "@/server/providers/bundles/EditableModelInput";
import { Switch } from "./ui/switch";
import { useConnectionSearch } from "./useConnectionSearch";
import { useConnectionModels } from "./useConnectionModels";
import { runtimeModelSummary } from "@/server/providers/bundles/modelPolicySummary";
import type { ServerNavigation } from "@/hooks/useServerNavigation";
import { ToolConnectionBar, ToolConnectionStep } from "./ToolConnectionStep";
import { useToolConnection } from "./useToolConnection";
import { routerLoginEmail } from "@/lib/routerAuth";
import { connectionBaseline, findConnectionFailure, rememberWebTest } from "./connectionHistory";
import { ConnectionFailure, ConnectionRoute, RouterAdvice, type TestResult } from "./ConnectionDiagnosis";
import type { MutableRefObject, ReactNode } from "react";
import type { ProviderBundleView } from "@/lib/api/providers";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  ChevronRight,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  Globe,
  Info,
  Loader2,
  Lock,
  Play,
  Plug,
  RefreshCw,
  Search,
  Share2,
  ShieldCheck,
  X,
  XCircle,
} from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { ClaudeIcon, CodexIcon, GeminiIcon } from "@/components/BrandIcons";
import { copyText } from "@/lib/clipboard";
import { cn } from "@/lib/utils";
import { useShareConnectInfoQuery } from "@/lib/query/share";
import { isRemoteWebMode } from "@/lib/api/auth";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import type { ConnectInfo, ShareRecord } from "@/lib/api/share";
import {
  allowsModel,
  canConnect,
  isConnectionPending,
  configuration,
  connectionAction,
  ConnectionActionError,
  shareLink,
  type ConnectionResult,
  type SetupStep,
  type Snippet,
} from "@/lib/shareConnection";

type CommandTarget = SetupStep["target"] | "curl";
type Task = "show" | "copy" | "test" | "models" | "refresh" | { target: CommandTarget };
type App = Snippet["app"];
/** Upstream diagnostics, optionally scoped to the App currently shown in the dialog. */
export type ConnectionDiagnostics = ReactNode | ((app?: App) => ReactNode);

function renderDiagnostics(diagnostics: ConnectionDiagnostics | undefined, app?: App) {
  return typeof diagnostics === "function" ? diagnostics(app) : diagnostics;
}

const TOOL_NAMES = { claude: "Claude Code", codex: "Codex", gemini: "Gemini CLI" };

const APP_ICONS: Record<string, typeof ClaudeIcon> = {
  claude: ClaudeIcon,
  codex: CodexIcon,
  gemini: GeminiIcon,
};

function AppIcon({ app, className }: { app: string; className?: string }) {
  const Icon = APP_ICONS[app];
  return Icon ? <Icon size={14} className={className} /> : null;
}

export function ShareConnectionDialog({
  share,
  bundle,
  diagnostics,
  diagnose,
  navigation,
  onOpenShareSettings,
  close,
}: {
  share: ShareRecord;
  bundle?: ProviderBundleView;
  diagnostics?: ConnectionDiagnostics;
  diagnose?: boolean;
  navigation?: ServerNavigation;
  onOpenShareSettings?: () => void;
  close: () => void;
}) {
  const { t } = useTranslation();
  const scope = useWorkspaceScope();
  const tenant = scope.role === "tenant";
  const remote = isRemoteWebMode() && !tenant;
  const email = ((remote && routerLoginEmail()) || scope.ownerEmail)?.trim().toLowerCase() || undefined;
  const enabled = canConnect(share);
  const subject = tenant ? scope.tenantEmail?.trim().toLowerCase() : email ?? share.ownerEmail?.trim().toLowerCase();
  const { sessionRevision, forApp } = useConnectionSearch(share, subject, bundle?.id, bundle?.revision);
  const query = useShareConnectInfoQuery(share.id, enabled, sessionRevision);
  const info = query.data;
  const [selected, setSelected] = useState(() => ({ app: diagnose ? bundle?.testApp : undefined, opened: Date.now() }));
  const [windows, setWindows] = useState(() => /Windows|^Win/i.test(navigator.platform || navigator.userAgent));
  const [once, setOnce] = useState(false);
  const content = useRef<HTMLDivElement>(null);
  const snippet = info?.snippets.find((s) => s.app === selected.app) ?? info?.snippets[0];
  const searchGrant = forApp(snippet?.app);
  const pending = !!info && !!snippet && isConnectionPending(share);
  const unavailable =
    (!enabled && !pending) ||
    query.isError ||
    (info && (info.shareId !== share.id || info.subdomain !== share.subdomain || !snippet));
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) close();
      }}
    >
      <DialogContent
        ref={content}
        className="w-[calc(100%-1rem)] max-w-[640px] overflow-hidden rounded-xl focus:outline-none"
        // Land on the dialog itself so no control shows a focus ring on open.
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          content.current?.focus();
        }}
      >
        <DialogHeader className="relative space-y-0 border-b-0 bg-transparent px-5 pb-4 pt-5 text-left sm:px-6 sm:text-left">
          <div className="flex min-w-0 items-start gap-3 pr-9">
            <div className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted/60 text-muted-foreground">
              <Plug className="size-5" />
            </div>
            <div className="min-w-0 flex-1">
              <DialogTitle className="truncate text-base">
                {bundle?.name ?? t("connection.connect")}
              </DialogTitle>
              <div className="mt-1 flex min-w-0 flex-wrap items-center gap-2">
                <code className="min-w-0 break-all font-mono text-xs text-muted-foreground">
                  {share.subdomain}
                </code>
                <span
                  className={cn(
                    "inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium",
                    share.freeAccess
                      ? "border-success/30 bg-success/10 text-success"
                      : "border-border bg-muted text-muted-foreground",
                  )}
                  title={t(share.freeAccess ? "connection.public" : "connection.private")}
                >
                  {share.freeAccess ? <Globe className="size-3" /> : <Lock className="size-3" />}
                  {t(share.freeAccess ? "connection.visibilityPublic" : "connection.visibilityPrivate")}
                </span>
              </div>
            </div>
          </div>
          <DialogDescription className="sr-only">
            {t(share.freeAccess ? "connection.public" : "connection.private")}
          </DialogDescription>
          <DialogClose asChild>
            <Button
              type="button"
              size="icon"
              variant="ghost"
              className="absolute right-3 top-3 size-8 text-muted-foreground hover:text-foreground"
              aria-label={t("common.close")}
            >
              <X className="size-4" />
            </Button>
          </DialogClose>
          {enabled && !unavailable && info && snippet && info.snippets.length > 0 && (
            <div className="pt-4">
              <div
                role="group"
                aria-label={t("usage.surface")}
                className="inline-flex max-w-full flex-wrap gap-1 rounded-lg bg-muted p-1"
              >
                {info.snippets.map((s) => {
                  const active = snippet.app === s.app;
                  return (
                    <button
                      key={s.app}
                      type="button"
                      aria-pressed={active}
                      disabled={info.snippets.length === 1}
                      onClick={() => { if (!active) setSelected({ app: s.app, opened: Date.now() }); }}
                      className={cn(
                        "inline-flex h-7 items-center gap-1.5 rounded-md px-3 text-xs font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-default",
                        active
                          ? "bg-background text-foreground shadow-sm"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      <AppIcon app={s.app} />
                      {TOOL_NAMES[s.app]}
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </DialogHeader>
        {unavailable ? (
          <Unavailable diagnostics={diagnostics} />
        ) : !info || !snippet ? (
          <div
            role="status"
            className="flex items-center justify-center gap-2 border-t border-border px-6 py-12 text-sm text-muted-foreground"
          >
            <Loader2 className="size-4 animate-spin" />
            {t("common.loading")}
          </div>
        ) : (
          <ConnectionSession
            key={JSON.stringify([share.id, sessionRevision, info.subdomain, bundle?.id, bundle?.revision, tenant, remote, subject])}
            searchGrant={searchGrant}
            pending={pending}
            opened={selected.opened}
            email={email}
            windows={windows}
            setWindows={setWindows}
            once={once}
            setOnce={setOnce}
            privateShare={!share.freeAccess}
            tenant={tenant}
            remote={remote}
            bundle={bundle}
            diagnostics={diagnostics}
            diagnose={diagnose}
            navigation={navigation}
            onOpenShareSettings={onOpenShareSettings}
            info={info}
            snippet={snippet}
            close={close}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function Callout({
  tone,
  icon: Icon,
  role,
  children,
}: {
  tone: "info" | "warning" | "danger";
  icon: typeof Info;
  role?: "alert" | "status";
  children: ReactNode;
}) {
  return (
    <div
      role={role}
      className={cn(
        "flex items-start gap-2.5 rounded-lg border px-3 py-2.5 text-xs leading-relaxed",
        tone === "info" && "border-border bg-muted/50 text-muted-foreground",
        tone === "warning" && "border-warning/30 bg-warning/10 text-foreground",
        tone === "danger" && "border-danger/30 bg-danger/10 text-foreground",
      )}
    >
      <Icon
        className={cn(
          "mt-0.5 size-3.5 shrink-0",
          tone === "warning" && "text-warning",
          tone === "danger" && "text-danger",
        )}
      />
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

function FieldLabel({ children }: { children: ReactNode }) {
  return <div className="mb-1.5 text-xs font-medium text-muted-foreground">{children}</div>;
}

function Unavailable({ diagnostics }: { diagnostics?: ConnectionDiagnostics }) {
  const { t } = useTranslation();
  return (
    <div className="min-w-0 space-y-4 overflow-y-auto border-t border-border px-5 py-5 text-sm sm:px-6">
      <Callout tone="danger" icon={AlertTriangle} role="alert">
        {t("connection.unavailable")}
      </Callout>
      {renderDiagnostics(diagnostics)}
    </div>
  );
}

type PanelProps = {
  searchGrant: ReturnType<ReturnType<typeof useConnectionSearch>["forApp"]>;
  pending: boolean;
  opened: number;
  email?: string;
  windows: boolean;
  setWindows: (value: boolean) => void;
  once: boolean;
  setOnce: (value: boolean) => void;
  privateShare: boolean;
  tenant: boolean;
  remote: boolean;
  info: ConnectInfo;
  bundle?: ProviderBundleView;
  diagnostics?: ConnectionDiagnostics;
  diagnose?: boolean;
  navigation?: ServerNavigation;
  onOpenShareSettings?: () => void;
  snippet: Snippet;
  close: () => void;
};

// Keep only model choices and discovery across tools. Switching tools still clears keys and diagnostics.
function ConnectionSession(props: PanelProps) {
  const { info, snippet, remote, bundle } = props;
  const selection = useConnectionModels(info, snippet.app, remote, bundle);
  return <ConnectionTool key={snippet.app} {...props} selection={selection} />;
}

type ToolProps = PanelProps & { selection: ReturnType<typeof useConnectionModels> };
type ConnectionTab = "setup" | "test" | "models";

// While sync retries, unmount the controls (including keys and in-flight
// actions), but retain this tool's watch, tab and reading position.
function ConnectionTool(props: ToolProps) {
  const { remote, diagnose, info, snippet, email, opened, pending, tenant, bundle } = props;
  const [tab, setTab] = useState<ConnectionTab>(remote && diagnose ? "test" : "setup");
  const scrollTop = useRef(0);
  const track = !tenant && bundle?.familyId !== "family.opencode_zen" && tab === "setup";
  const watch = useToolConnection(info.shareId, snippet.app, email, opened, track && !pending);
  if (pending) return <Unavailable diagnostics={props.diagnostics} />;
  return <ConnectionPanel {...props} watch={watch} tab={tab} setTab={setTab} scrollTop={scrollTop} />;
}

function ConnectionPanel({
  searchGrant,
  watch,
  tab,
  setTab,
  scrollTop,
  email,
  windows,
  setWindows,
  once,
  setOnce,
  privateShare,
  tenant,
  remote,
  bundle,
  diagnostics,
  diagnose,
  navigation,
  onOpenShareSettings,
  info,
  snippet,
  close,
  selection,
}: ToolProps & {
  watch: ReturnType<typeof useToolConnection>;
  tab: ConnectionTab;
  setTab: (tab: ConnectionTab) => void;
  scrollTop: MutableRefObject<number>;
}) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [key, setKey] = useState("");
  const [shareScoped, setShareScoped] = useState(false);
  const [error, setError] = useState<ReactNode>();
  const [copied, setCopied] = useState<string>();
  const [test, setTest] = useState<TestResult>();
  const zen = bundle?.familyId === "family.opencode_zen";
  const [zenCatalog, setCatalog] = useState<NonNullable<ConnectionResult["apps"]>[number]>();
  const step = useRef<HTMLDivElement>(null);
  const setupTab = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const node = panel.current!;
    node.scrollTop = scrollTop.current;
    return () => { scrollTop.current = node.scrollTop; };
  }, [scrollTop]);
  const [search, setSearch] = useState("");
  const filter = search.trim().toLowerCase();
  const resource = bundle?.surfaces[snippet.app];
  const policy = resource?.runtime?.modelPolicy;
  const showModel = !zen && !tenant;
  const selectable = showModel && policy?.mode !== "single";
  const rule = selectable && policy?.mode === "passthrough" ? policy.requestFilter : undefined;
  const allowed = rule?.mode === "allowlist" ? rule.models : undefined;
  const catalog = zen ? zenCatalog : selection.catalog;
  const loadingModels = zen ? busy : selection.loading;
  const available = catalog?.models.filter(m => allowsModel(rule, m.id)) ?? [];
  const models = available.filter(m => m.id.toLowerCase().includes(filter));
  const manualZen = bundle?.familyId === "family.opencode_zen" && policy?.mode === "passthrough"
    && !resource?.runtime?.testModel && (snippet.app === "claude" || snippet.app === "codex");
  const [choices, setChoices] = useState<ConnectionResult["choices"]>();
  const [listError, setListError] = useState<number>();
  const [choiceId, setChoiceId] = useState("");
  const [reload, setReload] = useState(0);
  const choice = choices?.find((item) => item.id === choiceId);
  const charge = t(manualZen ? "connection.zenTestHint" : "connection.charge");
  const request = useRef<AbortController | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const [filled, setFilled] = useState(false);
  const placeholder = t("connection.placeholder");
  const withKey = remote || filled;
  const build = (key?: string) => configuration(info, snippet, {
    bundle, windows, once, key, webSearch: searchGrant.enabled, model: selectable ? selection.value : undefined,
  });
  const config = build(withKey ? undefined : placeholder);
  const { cancel } = selection;
  const upstream = renderDiagnostics(diagnostics, snippet.app);
  useEffect(() => {
    const expire = () => {
      request.current?.abort();
      cancel();
      if (input.current) input.current.value = "";
      setFilled(false);
      setKey("");
      close();
    };
    const changed = (event: StorageEvent) => {
      if (!event.key || event.key === "tokenswitch_router_auth_v2" || event.key === "tokenswitch_client_token") expire();
    };
    window.addEventListener("storage", changed);
    window.addEventListener("tokenswitch-client-auth-expired", expire);
    return () => {
      window.removeEventListener("storage", changed);
      window.removeEventListener("tokenswitch-client-auth-expired", expire);
    };
  }, [close, cancel]);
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
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(undefined), 1500);
    return () => clearTimeout(timer);
  }, [copied]);
  async function copy(text: string, id: string) {
    try {
      await copyText(text);
      setCopied(id);
      toast.success(t("connection.copied"));
    } catch {
      setError(t("connection.copyFailed"));
    }
  }

  function selectTab(next: typeof tab) {
    setTab(next);
    setKey("");
    setError("");
    if (next === "models" && !catalog) {
      if (zen) void run("models");
      else void selection.load();
    }
  }

  function selectModel(id: string) {
    selection.select(id);
    setCopied(undefined);
  }

  function copyCommand(target: CommandTarget, key: string) {
    const { steps, curl } = build(key);
    const content = target === "curl" ? curl : steps.find((step) => step.target === target)?.content;
    if (content) return copy(content, target);
  }

  async function run(next: Task) {
    if (!remote) {
      if (typeof next === "object") await copyCommand(next.target, (filled && input.current?.value.trim()) || placeholder);
      return;
    }
    if (busy || (next === "test" && manualZen && !choice)) return;
    setBusy(true);
    setError("");
    if (next === "test") setTest(undefined);
    const controller = new AbortController();
    request.current = controller;
    try {
      const action = next === "models" || next === "refresh" || next === "test" ? next : "key";
      const start = Date.now();
      const baseline = action === "test" && !zen
        ? await connectionBaseline(info.shareId, snippet.app, controller.signal) : undefined;
      if (controller.signal.aborted) return;
      let data: ConnectionResult | undefined;
      try {
        data = await connectionAction(info, snippet.app, action, controller.signal,
          action === "test" && manualZen ? choice?.id : undefined);
      } finally {
        if (action === "test" && !zen) rememberWebTest(info.shareId, snippet.app, baseline?.since, start, data);
      }
      if (action === "key") setShareScoped(data.shareScoped === true);
      if (action === "test") {
        const record = baseline && !data.success
          ? await findConnectionFailure(baseline, data.status, controller.signal) : undefined;
        if (!controller.signal.aborted) setTest({ ...data, record });
      } else if (action !== "key")
        setCatalog(
          data.apps?.find((a) => a.app === snippet.app) ?? {
            app: snippet.app,
            state: "pending",
            models: [],
          },
        );
      else if (!data.apiToken) setError(t("connection.unavailable"));
      else if (next === "show") setKey(data.apiToken);
      else if (typeof next === "object") await copyCommand(next.target, data.apiToken);
      else await copy(data.apiToken, "key");
    } catch (error) {
      if (controller.signal.aborted) return;
      const status = error instanceof ConnectionActionError ? error.status : undefined;
      if (next === "test" && manualZen && (status === 403 || status === 409)) {
        setChoiceId("");
        setListError(status);
        setChoices([]);
      } else if (zen) {
        setError(t("connection.unavailable") + (status ? " · HTTP " + status : ""));
      } else if (next === "test") {
        setTest({ success: false, routerError: true, status });
      } else {
        setError(<>
          <RouterAdvice status={status} onOpenShareSettings={onOpenShareSettings} />
          {!!status && <p className="mt-1 font-mono text-xs text-muted-foreground">HTTP {status}</p>}
        </>);
      }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  const copyButton = (id: string, label: string, action: () => void) => (
    <Button
      size="icon"
      variant="ghost"
      className="size-8 shrink-0 text-muted-foreground hover:text-foreground"
      title={label}
      aria-label={label}
      disabled={busy}
      onClick={action}
    >
      {copied === id ? <Check className="size-4 text-success" /> : <Copy className="size-4" />}
    </Button>
  );
  const baseField = (
    <div>
      <FieldLabel>
        {t("connection.baseUrl")} · {TOOL_NAMES[snippet.app]}
      </FieldLabel>
      <div className="flex min-h-10 items-center gap-1 rounded-lg border border-border bg-muted/40 py-1 pl-3 pr-1">
        <code className="min-w-0 flex-1 break-all font-mono text-[13px]">{config.base}</code>
        {copyButton("base", t("common.copy") + " API URL", () => void copy(config.base, "base"))}
      </div>
    </div>
  );
  const shareLinkButton = (
    <Button
      size="sm"
      variant="ghost"
      className="text-muted-foreground hover:text-foreground"
      onClick={() => void copy(shareLink(info), "link")}
    >
      {copied === "link" ? <Check className="size-4 text-success" /> : <Share2 className="size-4" />}
      {t("connection.link")}
    </Button>
  );

  const stepHints = {
    toml: t("connection.top"),
    settings: t(snippet.app === "claude" ? "connection.claudeFile" : "connection.geminiFile"),
    env: t("connection.envFile"),
    shell: once ? undefined : t("connection.reopen"),
  };
  const codeBlock = (target: CommandTarget, title: string, content: string, needsKey = true, hint?: string) => (
    <div key={target} className="min-w-0 overflow-hidden rounded-lg border border-border">
      <div className="flex flex-wrap items-center justify-between gap-1 bg-muted/50 px-3 py-1">
        <span className="min-w-0 [overflow-wrap:anywhere] text-xs font-medium">{title}</span>
        <Button
          variant="ghost"
          size="sm"
          className="ml-auto h-8 px-2 text-xs"
          disabled={busy || (target !== "curl" && config.invalidModel)}
          onClick={() => void (needsKey ? run({ target }) : copy(content, target))}
        >
          {copied === target ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
          {t(needsKey && withKey ? "connection.withKey" : "common.copy")}
        </Button>
      </div>
      {hint && <p className="break-words px-3 pt-2 text-xs text-muted-foreground">{hint}</p>}
      <pre className="max-h-64 overflow-auto whitespace-pre-wrap break-all bg-muted/20 p-3 font-mono text-xs leading-relaxed">
        {content}
      </pre>
    </div>
  );

  const catalogStatus = !allowed && selection.loaded && (selection.loading || selection.failure || !available.length) && (
    <div role="status" className="text-xs text-muted-foreground">
      {t(selection.loading ? "connection.loadingModels" : selection.failure ? "providerEdit.modelLoadFailed" : "connection.emptyModels")}
      {!selection.loading && (
        <button type="button" className="ml-1 underline" onClick={() => void selection.load(true)}>
          {t("common.retry")}
        </button>
      )}
    </div>
  );

  const tabs = [
    { id: "setup", label: t("connection.setup") },
    { id: "models", label: t("connection.models") },
    { id: "test", label: t("bundleActions.diagnostics") },
  ] as const;
  return (
    <>
      {remote && <div role="tablist" className="flex flex-wrap gap-x-5 border-b border-border px-5 sm:px-6">
        {tabs.map((item) => {
          const active = tab === item.id;
          return (
            <button
              key={item.id}
              ref={item.id === "setup" ? setupTab : undefined}
              type="button"
              role="tab"
              aria-selected={active}
              aria-pressed={active}
              disabled={busy}
              onClick={() => selectTab(item.id)}
              className={cn(
                "relative -mb-px border-b-2 py-2.5 text-sm font-medium transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-60",
                active
                  ? "border-primary text-foreground"
                  : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {item.label}
            </button>
          );
        })}
      </div>}
      <div ref={panel} className="min-w-0 flex-1 space-y-5 overflow-y-auto px-5 py-5 text-sm sm:px-6">
        {!remote && diagnose && upstream}
        {!remote && <h3 className="border-b border-border pb-2 font-medium">{t("connection.setup")}</h3>}
        {error && (
          <Callout tone="danger" icon={AlertTriangle} role="alert">
            {error}
          </Callout>
        )}
        {tab === "setup" && (
          <>
            <div>
              <FieldLabel>{tenant ? "API Key" : t("connection.myKey")}</FieldLabel>
              {remote ? (
                <>
                  <div className="flex min-h-10 items-center gap-0.5 rounded-lg border border-border bg-muted/40 py-1 pl-3 pr-1">
                    <code
                      className={cn(
                        "min-w-0 flex-1 break-all font-mono text-[13px]",
                        !key && "tracking-widest text-muted-foreground",
                      )}
                    >
                      {key || "••••••••••••••••"}
                    </code>
                    <Button
                      size="icon"
                      variant="ghost"
                      className="size-8 shrink-0 text-muted-foreground hover:text-foreground"
                      disabled={busy}
                      aria-label={t(key ? "connection.hide" : "connection.show")}
                      title={t(key ? "connection.hide" : "connection.show")}
                      onClick={() => (key ? setKey("") : void run("show"))}
                    >
                      {key ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                    </Button>
                    {copyButton("key", t("common.copy") + " API Key", () => void run("copy"))}
                  </div>
                  <p className="mt-1.5 flex items-start gap-1.5 text-xs text-muted-foreground">
                    <ShieldCheck className="mt-px size-3.5 shrink-0" />
                    {t(shareScoped ? "connection.shareSecret" : "connection.secret")}
                  </p>
                </>
              ) : (
                <div className="space-y-2">
                  {tenant && <Callout tone="info" icon={Info}>{t("connection.tenant")}</Callout>}
                  <div className="flex flex-wrap items-center gap-2">
                    <Button asChild size="sm">
                      <a href={shareLink(info)} target="_blank" rel="noopener noreferrer">
                        {t("connection.getKey")}
                        <ExternalLink className="size-3.5" />
                      </a>
                    </Button>
                    {!tenant && (
                      <Input
                        ref={input}
                        type="password"
                        autoComplete="new-password"
                        data-1p-ignore="true"
                        data-lpignore="true"
                        className="min-w-0 flex-1 basis-64"
                        aria-label={t("connection.paste")}
                        placeholder={t("connection.paste")}
                        onChange={(event) => setFilled(!!event.currentTarget.value.trim())}
                      />
                    )}
                  </div>
                  <p className="text-xs text-muted-foreground">
                    {t(filled ? "connection.secret" : "connection.replace")}
                  </p>
                </div>
              )}
            </div>
            <div className="space-y-3">
              <div className={showModel ? "flex flex-wrap items-start gap-3" : "flex flex-wrap items-center justify-between gap-2"}>
                <label className={cn("flex flex-wrap gap-2 text-xs font-medium", showModel ? "flex-col" : "items-center")}>
                  {t("connection.system")}
                  <select
                    className="h-8 max-w-full rounded-md border border-input bg-background px-2"
                    value={windows ? "windows" : "unix"}
                    disabled={busy}
                    onChange={(event) => { setWindows(event.target.value === "windows"); setCopied(undefined); }}
                  >
                    <option value="unix">macOS / Linux</option>
                    <option value="windows">Windows PowerShell</option>
                  </select>
                </label>
                {showModel && (policy?.mode === "single" ? (
                  <p className="min-w-0 flex-1 basis-60 self-center text-xs [overflow-wrap:anywhere]">
                    {t("connection.fixedModel", { model: policy.upstreamModel })}
                  </p>
                ) : (
                  <div className="min-w-0 flex-1 basis-64 space-y-2 text-xs">
                    <div className="font-medium">{t("connection.model")}</div>
                    <EditableModelInput
                      matchFieldWidth
                      aria-label={t("connection.model")}
                      aria-invalid={config.invalidModel || undefined}
                      className="h-8 min-w-0 flex-1 text-xs"
                      disabled={busy}
                      ready
                      isFetching={!allowed && selection.loading}
                      onOpen={() => { if (!allowed) void selection.load(); }}
                      value={selection.value ?? config.model ?? ""}
                      placeholder={allowed ? t("connection.chooseModel") : t("connection.toolDefault")}
                      onValueChange={selectModel}
                      options={allowed
                        ? allowed.map(id => ({ id }))
                        : [{ id: "", name: t("connection.toolDefault") }, ...available]}
                      labels={{ choose: t("connection.chooseModel"), search: t("bundleActions.search"), noMatch: t("bundleActions.noMatch") }}
                      status={catalogStatus}
                    >
                      {config.invalidModel ? (
                        <p role="alert" className="text-danger">{t("connection.modelDenied")}</p>
                      ) : config.modelHint ? (
                        <p className="text-muted-foreground">{t("connection.pickHint")}</p>
                      ) : snippet.app === "claude" && config.model && (
                        <p className="text-muted-foreground">
                          {t(config.pinClaudeAliases ? "connection.claudeAliasesHint" : "connection.haikuHint")}
                        </p>
                      )}
                    </EditableModelInput>
                  </div>
                ))}
                <div
                  role="group"
                  aria-label={t("connection.duration")}
                  className="inline-flex max-w-full flex-wrap gap-1 rounded-lg bg-muted p-1"
                >
                  {[false, true].map((temporary) => (
                    <button
                      key={String(temporary)}
                      type="button"
                      aria-pressed={once === temporary}
                      disabled={busy}
                      onClick={() => { setOnce(temporary); setCopied(undefined); }}
                      className={cn(
                        "h-7 rounded-md px-3 text-xs font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                        once === temporary
                          ? "bg-background text-foreground shadow-sm"
                          : "text-muted-foreground hover:text-foreground",
                      )}
                    >
                      {t(temporary ? "connection.once" : "connection.saved")}
                    </button>
                  ))}
                </div>
              </div>
              {searchGrant.visible && (
                <div className="min-w-0 space-y-1 text-xs [overflow-wrap:anywhere]">
                  <div className="flex items-center gap-2">
                    <Switch id="connection-search" checked={searchGrant.enabled} disabled={busy || searchGrant.saving || !!searchGrant.error}
                      onCheckedChange={() => { setCopied(undefined); void searchGrant.change(); }} />
                    <label htmlFor="connection-search">{t("share.grantMedia.operations.tool_web_search")}</label>
                  </div>
                  <p role="status">{searchGrant.error ? null : searchGrant.saving ? t("connection.searchSaving") : t(searchGrant.enabled ? "connection.searchOn" : "connection.searchOff", { tool: TOOL_NAMES[snippet.app] })}
                    {searchGrant.tokens && <span className="block text-muted-foreground">{t("connection.searchTokens")}</span>}
                    {searchGrant.hint && <span className="block">{t(searchGrant.hint)}</span>}
                  </p>
                </div>
              )}
              {searchGrant.error && <p role="alert" className="text-xs text-destructive [overflow-wrap:anywhere]">
                {t(searchGrant.error)} <button className="underline" type="button" onClick={searchGrant.retry}>{t("common.retry")}</button>
              </p>}
              <p className="text-xs text-muted-foreground">{t(once ? "connection.onceHint" : "connection.savedHint")}</p>
              {config.steps.map(({ target, path, content, needsKey }, i) =>
                codeBlock(
                  target,
                  (i + 1) + ". " + (path ? t("connection.file", { path }) : t("connection.terminal")),
                  content,
                  needsKey,
                  stepHints[target],
                ),
              )}
              {snippet.app === "gemini" && (
                <p className="text-xs text-muted-foreground">{t(once ? "connection.geminiAuth" : "connection.geminiProject")}</p>
              )}
              {once && snippet.app === "claude" && (
                <p className="text-xs text-muted-foreground">{t("connection.claudePriority")}</p>
              )}
              {!once && (
                <p className="break-words text-xs text-muted-foreground">
                  {t({ claude: "connection.undoClaude", codex: "connection.undoCodex", gemini: "connection.undoGemini" }[snippet.app])}
                </p>
              )}
              {!showModel && config.modelHint && <p className="text-xs text-muted-foreground">{t("connection.modelHint")}</p>}
              {!tenant && !zen && (
                <ToolConnectionStep searchVisible={searchGrant.visible} step={step} watch={watch} steps={config.steps} tool={TOOL_NAMES[snippet.app]}
                  personal={!!email} navigation={navigation} />
              )}
            </div>
            <details className="group rounded-lg border border-border">
              <summary className="flex cursor-pointer list-none items-center gap-2 p-3 font-medium [&::-webkit-details-marker]:hidden">
                <ChevronRight className="size-4 transition-transform group-open:rotate-90" />
                {t("connection.other")}
              </summary>
              <div className="space-y-3 px-3 pb-3">
                <p className="text-xs text-muted-foreground">{t("connection.compatible")}</p>
                {baseField}
                {codeBlock("curl", "cURL · GET /v1/models", config.curl)}
              </div>
            </details>
            {!remote && !diagnose && upstream}
          </>
        )}
        {tab === "test" && (
          <div className="space-y-4">
            <div>
              <FieldLabel>{t("connection.route")}</FieldLabel>
              {!zen ? (
                <ConnectionRoute service={bundle?.name ?? info.subdomain} busy={busy} result={test} />
              ) : (
                <div className="flex flex-wrap items-center gap-1.5">
                  {["Router", "Client", bundle?.name ?? info.subdomain].map((node, index) => (
                    <span key={index} className="contents">
                      {index > 0 && <ArrowRight className="size-3.5 text-muted-foreground" />}
                      <span className="inline-flex max-w-full items-center gap-1.5 rounded-md border border-border bg-muted/40 px-2 py-1 text-xs font-medium">
                        {index === 2 && <AppIcon app={snippet.app} />}
                        <span className="truncate">{node}</span>
                      </span>
                    </span>
                  ))}
                </div>
              )}
            </div>
            <Callout tone="warning" icon={AlertTriangle}>
              {charge}
            </Callout>
            {manualZen && (
              <div className="min-w-0">
                {choices === undefined ? (
                  <p role="status" className="flex items-center gap-2 text-muted-foreground">
                    <Loader2 className="size-4 animate-spin" />
                    {t("common.loading")}
                  </p>
                ) : choices.length ? (
                  <label className="block">
                    <FieldLabel>{t("providerBundle.testModel")}</FieldLabel>
                    <div className="flex min-w-0 gap-2">
                      <select
                        className="h-9 min-w-0 flex-1 rounded-md border border-input bg-background px-2 font-mono text-[13px] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                        value={choiceId}
                        disabled={busy}
                        onChange={(event) => { setChoiceId(event.target.value); setError(""); setTest(undefined); }}
                      >
                        <option value="" disabled>{t("connection.zenChoose")}</option>
                        {choices.map(({ id, probe }) => <option key={id} value={id}>{probe.requestedModel}</option>)}
                      </select>
                      <Button
                        type="button"
                        variant="outline"
                        size="icon"
                        className="size-9 shrink-0"
                        disabled={busy || !choices}
                        aria-label={t("connection.refresh")}
                        title={t("connection.refresh")}
                        onClick={() => setReload((n) => n + 1)}
                      >
                        <RefreshCw className="size-4" />
                      </Button>
                    </div>
                  </label>
                ) : (
                  <div className="space-y-2">
                    <Callout tone="danger" icon={AlertTriangle} role="alert">
                      {t(listError && listError !== 409 ? "connection.unavailable" : "connection.zenUnavailable")}
                      {listError && " · HTTP " + listError}
                    </Callout>
                    <Button variant="outline" size="sm" disabled={busy}
                      onClick={() => setReload((n) => n + 1)}>
                      <RefreshCw className="size-4" />
                      {t("connection.refresh")}
                    </Button>
                  </div>
                )}
              </div>
            )}
            <Button disabled={busy || (manualZen && !choice)} onClick={() => void run("test")}>
              {busy ? <Loader2 className="size-4 animate-spin" /> : <Play className="size-4" />}
              {busy ? t(zen ? "common.loading" : "connection.testing") : t("connection.start")}
            </Button>
            {test && (
              <div
                role="status"
                className={cn(
                  "flex items-start gap-3 rounded-lg border p-3",
                  test.success ? "border-success/30 bg-success/10" : "border-danger/30 bg-danger/10",
                )}
              >
                {test.success ? (
                  <CheckCircle2 className="mt-0.5 size-5 shrink-0 text-success" />
                ) : (
                  <XCircle className="mt-0.5 size-5 shrink-0 text-danger" />
                )}
                <div className="min-w-0 flex-1 space-y-2 [overflow-wrap:anywhere]">
                  {test.record ? (
                    <ConnectionFailure request={test.record} navigation={navigation} />
                  ) : test.record === null || test.routerError ? (
                    <RouterAdvice status={test.status} noRecord={test.record === null} onOpenShareSettings={onOpenShareSettings} />
                  ) : (
                    <p className="font-medium">{t(test.success ? "connection.ok" : "connection.failed")}</p>
                  )}
                  <div className="flex flex-wrap gap-x-3 gap-y-1 font-mono text-xs text-muted-foreground">
                    {!!test.status && <span>HTTP {test.status}</span>}
                    {test.durationMs !== undefined && <span>{test.durationMs} ms</span>}
                    {zen && test.failure && <span className="break-all">{test.failure}</span>}
                  </div>
                </div>
              </div>
            )}
            {upstream && (
              <details open={diagnose} className="group rounded-lg border border-border">
                <summary className="flex cursor-pointer list-none items-center gap-2 px-3 py-2.5 text-sm font-medium [&::-webkit-details-marker]:hidden">
                  <ChevronRight className="size-4 text-muted-foreground transition-transform group-open:rotate-90" />
                  {t("bundleActions.upstream")}
                  <span className="ml-auto inline-flex items-center gap-1.5 rounded-md border border-border bg-muted/40 px-2 py-0.5 text-xs font-normal text-muted-foreground">
                    <AppIcon app={snippet.app} />
                    {t("upstreamChecks.scope")}
                  </span>
                </summary>
                <div className="border-t border-border p-3">{upstream}</div>
              </details>
            )}
          </div>
        )}
        {tab === "models" && (
          <div className="space-y-3">
            {policy && (!zen || policy.mode === "single") && (
              <Callout tone="info" icon={Info}>
                <span className="break-all">
                  {runtimeModelSummary(policy, t)}
                </span>
              </Callout>
            )}
            {selection.failure && (
              <Callout tone="danger" icon={AlertTriangle} role="alert">
                <RouterAdvice status={selection.failure.status} onOpenShareSettings={onOpenShareSettings} />
                {!!selection.failure.status && <p className="mt-1 font-mono text-xs text-muted-foreground">HTTP {selection.failure.status}</p>}
              </Callout>
            )}
            <div className="flex gap-2">
              <div className="relative min-w-0 flex-1">
                <Search className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  aria-label={t("bundleActions.search")}
                  placeholder={t("bundleActions.search")}
                  className="h-9 pl-8"
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                />
              </div>
              <Button
                variant="outline"
                className="h-9 shrink-0"
                disabled={loadingModels}
                aria-label={t("connection.refresh")}
                onClick={() => void (zen ? run("refresh") : selection.load(true))}
              >
                <RefreshCw className={cn("size-4", loadingModels && "animate-spin")} />
                <span className="hidden sm:inline">{t("connection.refresh")}</span>
              </Button>
            </div>
            {catalog?.state === "stale" && (
              <Callout tone="warning" icon={AlertTriangle}>
                {t("connection.stale")}
              </Callout>
            )}
            {!!available.length && (
              <div className="text-xs text-muted-foreground">
                {t("connection.modelCount", { count: models.length })}
              </div>
            )}
            {!!available.length && !models.length && (
              <p className="py-6 text-center text-muted-foreground">{t("bundleActions.noMatch")}</p>
            )}
            {!!models.length && (
              <ul className="divide-y divide-border overflow-hidden rounded-lg border border-border">
                {models.map(({ id }) => (
                  <li
                    key={id}
                    className="flex items-center justify-between gap-2 py-1 pl-3 pr-1 hover:bg-muted/40"
                  >
                    <code className="min-w-0 flex-1 break-all font-mono text-[13px]">{id}</code>
                    {selectable && (
                      <Button type="button" variant="ghost" size="sm" className="shrink-0 gap-1 px-2"
                        aria-label={t("connection.useModel") + " " + id} title={t("connection.useModel")}
                        onClick={() => {
                          selectModel(id);
                          selectTab("setup");
                          if (panel.current) panel.current.scrollTop = 0;
                          setupTab.current?.focus();
                        }}
                      >
                        <ArrowRight className="size-4" />
                        <span className="hidden sm:inline">{t("connection.useModel")}</span>
                      </Button>
                    )}
                    {copyButton(
                      "model:" + id,
                      t("common.copy") + " " + id,
                      () => void copy(id, "model:" + id),
                    )}
                  </li>
                ))}
              </ul>
            )}
            {!available.length && (
              <p className="flex items-center justify-center gap-2 py-8 text-muted-foreground">
                {loadingModels && <Loader2 className="size-4 animate-spin" />}
                {t(loadingModels ? "common.loading" : "connection.empty")}
              </p>
            )}
          </div>
        )}
      </div>
      {tab === "setup" && !tenant && !zen && !watch.hidden && (
        <ToolConnectionBar panel={panel} step={step} watch={watch} tool={TOOL_NAMES[snippet.app]} personal={!!email} />
      )}
      <DialogFooter className="flex-row flex-wrap items-center justify-between gap-2 px-5 py-3 sm:justify-between sm:px-6">
        <div className="min-w-0 flex-1 basis-52">
          {shareLinkButton}
          {privateShare && !tenant && <p className="text-xs text-muted-foreground">{t("share.invite.linkHint")}</p>}
        </div>
        {remote && tab === "setup" && (
          <Button
            size="sm"
            variant="outline"
            disabled={busy}
            title={charge}
            onClick={() => {
              selectTab("test");
              if (!manualZen) void run("test");
            }}
          >
            <Play className="size-3.5" />
            {t("connection.test")}
          </Button>
        )}
      </DialogFooter>
    </>
  );
}
