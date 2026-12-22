import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  ArrowRight,
  CheckCircle2,
  ChevronRight,
  Clock3,
  Copy,
  Download,
  Expand,
  ExternalLink,
  FlaskConical,
  ImageIcon,
  Info,
  Layers,
  LoaderCircle,
  MessageSquare,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import {
  providersApi,
  type CodexImageHistory,
  type CodexImageModels,
  type CodexImageTest,
  type CodexProbeMode,
} from "@/lib/api/providers";
import { HttpResponseError } from "@/lib/runtime";
import { cn } from "@/lib/utils";
import type { CodexFeatureOptionValues } from "./CodexFeatureOptions";

interface ProbeProps {
  providerId?: string;
  revision?: number;
  dirty?: boolean;
  fixedModel?: string;
  shareId?: string;
  values: CodexFeatureOptionValues;
  busy: boolean;
  setBusy: (value: boolean) => void;
}

const modes = {
  "images-bridge": { icon: Layers, label: "codexOauth.probe_images-bridge" },
  images: { icon: ImageIcon, label: "codexOauth.probe_images" },
  chat: { icon: MessageSquare, label: "codexOauth.probe_chat" },
} as const;

const errors: Record<string, string> = {
  image_test_catalog_unavailable: "codexOauth.catalogFailed",
  image_test_model_missing: "codexOauth.missing",
  image_test_fixed_model: "codexOauth.changed",
  image_test_disabled: "codexOauth.changed",
  image_test_invalid_model: "codexOauth.invalidModel",
  image_test_revision_changed: "codexOauth.changed",
  image_test_binding_changed: "codexOauth.changed",
  image_test_confirmation_invalid: "codexOauth.expired",
  provider_requested_model_filtered: "codexOauth.filtered",
  provider_reauthorization_required: "codexOauth.reauthorize",
  image_text_model_unavailable: "codexOauth.missing",
  model_not_found: "codexOauth.missing",
  permission_denied: "codexOauth.noAccess",
  provider_access_denied: "codexOauth.noAccess",
  unsupported_parameter: "codexOauth.unsupportedParam",
  unknown_parameter: "codexOauth.unsupportedParam",
  invalid_request_error: "codexOauth.rejected",
  rate_limit_exceeded: "codexOauth.imageRateLimited",
  missing_final_image: "codexOauth.noImage",
};

function errorTranslation(code?: string) {
  return code && Object.prototype.hasOwnProperty.call(errors, code) ? errors[code] : undefined;
}

function errorKey(cause: unknown, fallback: string) {
  if (!(cause instanceof Error)) return fallback;
  const code = cause instanceof HttpResponseError ? cause.code : undefined;
  return errorTranslation(code) ?? errorTranslation(cause.message) ?? fallback;
}

function duration(ms: number) {
  const seconds = Math.max(0, Math.ceil(ms / 1000));
  return Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");
}

// Only pass public routing hints to the configured Router. No ticket, login,
// prompt or generated image leaves this window.
export function shareImageTestUrl(
  router: string | null | undefined,
  share: string,
  provider: string,
  model: string,
  action: "auto" | "explicit" | "generate" | "edit" = "auto",
  transport?: "images" | "images-bridge",
) {
  const chat = action === "explicit" || action === "auto";
  if (!router || !share || !provider || (chat ? !model : !transport)) return;
  try {
    const url = new URL(router);
    if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) return;
    const target = new URL("/", url.origin);
    target.search = new URLSearchParams({
      tab: "mine",
      focusKind: "share",
      focusId: share,
      action: "connect",
      imageTest: action,
      imageProvider: provider,
      ...(chat ? { chatModel: model } : { imageTransport: transport! }),
    }).toString();
    return target.href;
  } catch {
    return;
  }
}

function ImageResult({ result }: { result: CodexImageTest }) {
  const { t } = useTranslation();
  const [copyState, setCopyState] = useState<"copy" | "copied" | "copyFailed">("copy");
  // Older clients used missing_final_image for HTTP errors without an error code.
  const status = result.status ?? 0;
  const error =
    result.error === "missing_final_image" && (status < 200 || status >= 300)
      ? undefined
      : result.error;
  const failure =
    errorTranslation(error) ??
    (status === 429
      ? "codexOauth.imageRateLimited"
      : status === 400 || status === 422
        ? "codexOauth.rejected"
        : "codexOauth.probeFailed");
  const size = result.width + " × " + result.height;
  const preview = result.ok && result.preview;
  const format = result.format || "png";
  const download = preview && (
    <Button asChild variant="outline" size="sm">
      <a href={preview} download={"codex-image." + format}>
        <Download className="mr-2 size-4" />
        {t("codexOauth.probeDownload")}
      </a>
    </Button>
  );
  return (
    <>
      {preview ? (
        <Dialog>
          <div className="image-output">
            <DialogTrigger asChild>
              <button
                type="button"
                className="relative mx-auto block w-full max-w-44 rounded-lg border border-border bg-muted/20 p-1"
                aria-label={t("codexOauth.zoom")}
              >
                <img
                  className="aspect-square w-full rounded-md object-contain"
                  src={preview}
                  alt={size}
                />
                <Expand className="absolute bottom-2 right-2 size-6 rounded border border-border bg-background p-1" />
              </button>
            </DialogTrigger>
            <div className="min-w-0 space-y-3">
              <p className="font-medium">
                {size} · {format.toUpperCase()}
              </p>
              {result.specMismatch && (
                <p className="flex items-start gap-1.5 text-xs leading-5 text-amber-800 dark:text-amber-300">
                  <Info className="mt-0.5 size-4 shrink-0" />
                  {t("codexOauth.sizeMismatch", { size: result.requestedSize?.replace("x", " × ") })}
                </p>
              )}
              <div className="flex flex-wrap items-center gap-2">
                {download}
                <DialogTrigger asChild>
                  <Button variant="ghost" size="sm" type="button">
                    {t("codexOauth.zoom")}
                  </Button>
                </DialogTrigger>
              </div>
            </div>
          </div>
          <DialogContent
            zIndex="top"
            aria-describedby={undefined}
            className="w-[94vw] max-w-3xl gap-3 rounded-lg p-4"
          >
            <div className="flex items-center justify-between gap-2">
              <DialogTitle>
                {size} · {format.toUpperCase()}
              </DialogTitle>
              <DialogClose asChild>
                <Button variant="outline" type="button" size="icon" aria-label={t("common.close")}>
                  <X className="size-4" />
                </Button>
              </DialogClose>
            </div>
            <img src={preview} alt={size} className="min-h-0 max-h-[65vh] w-full object-contain" />
            <div>{download}</div>
          </DialogContent>
        </Dialog>
      ) : (
        <p className="break-words text-sm text-red-800 dark:text-red-300" role="alert">
          {t(failure, { model: result.model })}
        </p>
      )}
      <details className="text-xs text-muted-foreground">
        <summary className="w-fit cursor-pointer py-1">{t("codexOauth.details")}</summary>
        <div className="mt-1 space-y-2 rounded-md bg-muted/50 p-3">
          <p>
            HTTP {result.status} · {result.latencyMs} ms{" "}
            {error && <code className="break-all">{error}</code>}
            {result.param && <code className="break-all"> · {result.param}</code>}
          </p>
          {result.requestedSize && (
            <p>{t("codexOauth.spec", { size: result.requestedSize.replace("x", " × ") })}</p>
          )}
          {result.requestId && (
            <div className="flex flex-wrap items-center gap-2">
              <code className="min-w-0 break-all">{result.requestId}</code>
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(result.requestId!);
                    setCopyState("copied");
                  } catch {
                    setCopyState("copyFailed");
                  }
                }}
              >
                <Copy className="mr-1 size-3" />
                {t("codexOauth." + copyState)}
              </Button>
            </div>
          )}
        </div>
      </details>
    </>
  );
}

function Probe({
  providerId,
  revision,
  fixedModel,
  shareId,
  values,
  mode,
  active,
  busy,
  setBusy,
}: ProbeProps & {
  providerId: string;
  mode: CodexProbeMode;
  active: boolean;
}) {
  const { t } = useTranslation();
  const chat = mode === "chat";
  const [menu, setMenu] = useState<CodexImageModels>();
  const [catalogTime, setCatalogTime] = useState(0);
  const [local, setLocal] = useState(false);
  const [shareAction, setShareAction] = useState<"generate" | "edit" | "auto" | "explicit">(chat ? "explicit" : "generate");
  const [selectedImage, setSelectedImage] = useState("gpt-image-2");
  const [selected, setSelected] = useState("");
  const [refresh, setRefresh] = useState(0);
  const [catalogError, setCatalogError] = useState("");
  const [failure, setFailure] = useState("");
  const [result, setResult] = useState<CodexImageTest>();
  const [now, setNow] = useState(Date.now);
  const [started, setStarted] = useState(0);
  const [received, setReceived] = useState(0);
  const [generating, setGenerating] = useState(false);
  const running = useRef(false);
  const chatModel = fixedModel || selected || menu?.preferred || "";
  const listed = menu?.models.includes(chatModel);
  const waiting = chat && !menu && !catalogError;
  const ticketEnd = result?.ticket ? started + (result.ticketTtlMs ?? 120000) : 0;
  const evidenceEnd = result?.evidenceRemainingMs ? received + result.evidenceRemainingMs : 0;
  const expired = !!ticketEnd && now >= ticketEnd;
  const evidence = evidenceEnd && now >= evidenceEnd ? "unknown" : result?.evidence;
  const supported = result?.ok !== false && evidence === "supported" && evidenceEnd > now;
  const auto = chat && values.codexChatImageMode === "auto" && selectedImage === "gpt-image-2";
  const handoff =
    auto &&
    supported &&
    shareId &&
    shareImageTestUrl(result?.routerUrl, shareId, providerId, chatModel);

  const shareUrl = result?.active && result.ok === undefined && shareId && selectedImage === "gpt-image-2"
    ? shareImageTestUrl(result.routerUrl, shareId, providerId, chatModel, shareAction, chat ? undefined : mode)
    : undefined;
  const onShare = !!shareUrl && !local;
  const verification = selectedImage === "gpt-image-2" ? menu?.verification?.[chatModel] : undefined;
  const verificationText = (surface: "http" | "ws") => {
    const entry = verification?.[surface];
    const remaining = catalogTime + (entry?.remainingMs ?? 0) - now;
    if (remaining <= 0 || !entry?.state) return t("codexOauth.evidence_unknown");
    return t("codexOauth.evidence_" + entry.state) + " · " + duration(remaining);
  };

  // Keep a completed image in this editor only. A pending confirmation
  // never survives leaving its mode, even if the user immediately returns.
  useEffect(() => {
    if (active) {
      setNow(Date.now());
    } else {
      setFailure("");
      setResult((previous) => (previous?.ok ? previous : undefined));
    }
  }, [active]);

  useEffect(() => {
    if (!active || !chat || menu || catalogError) return;
    const controller = new AbortController();
    providersApi
      .codexImageModels(providerId, revision, refresh > 0, controller.signal)
      .then((data) => {
        if (!controller.signal.aborted) {
          setMenu(data);
          setCatalogTime(Date.now());
          setNow(Date.now());
        }
      })
      .catch((error) => {
        if (!controller.signal.aborted) setCatalogError(errorKey(error, "codexOauth.catalogFailed"));
      });
    return () => controller.abort();
  }, [active, chat, providerId, revision, refresh, menu, catalogError]);

  const counting = active && (busy || now < ticketEnd || now < evidenceEnd || !!verification && now < catalogTime + Math.max(verification.http.remainingMs ?? 0, verification.ws.remainingMs ?? 0));
  useEffect(() => {
    if (!counting) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [counting]);

  function clear() {
    setFailure("");
    setResult(undefined);
  }
  async function run(ticket?: string) {
    if (running.current || (chat && !listed) || (ticket && onShare)) return;
    const start = Date.now();
    if (ticket && (ticket !== result?.ticket || start >= ticketEnd)) {
      setNow(start);
      return;
    }
    running.current = true;
    clear();
    setBusy(true);
    setGenerating(!!ticket);
    setStarted(start);
    setNow(start);
    try {
      const data = await providersApi.testCodexImage(providerId, mode, {
        expectedRevision: revision,
        imageModel: selectedImage === "gpt-image-2" ? undefined : selectedImage,
        chatModel: chat ? chatModel : undefined,
        ticket,
      });
      if (data.mode !== mode || (chat && data.model !== chatModel) || data.imageModel !== selectedImage) {
        setFailure("codexOauth.changed");
        return;
      }
      if (chat && selectedImage === "gpt-image-2" && menu?.verification?.[chatModel]) {
        const entry = menu.verification[chatModel];
        const remainingMs = data.evidenceRemainingMs ? data.evidenceRemainingMs + Date.now() - catalogTime : 0;
        setMenu({ ...menu, verification: { ...menu.verification, [chatModel]: {
          ...entry, http: { state: data.evidence, remainingMs },
        } } });
      }
      setResult(data);
      setReceived(Date.now());
    } catch (error) {
      setFailure(errorKey(error, ticket ? "codexOauth.generationFailed" : "codexOauth.checkFailed"));
    } finally {
      setBusy(false);
      setNow(Date.now());
      running.current = false;
    }
  }
  if (!active) return null;
  const model =
    result?.model ||
    (chat
      ? chatModel
      : mode === "images"
        ? selectedImage
        : fixedModel || values.codexImageResponsesModel?.trim() || "gpt-6.2-sol");
  const imageModel = result?.imageModel || selectedImage;
  const hasResult = result?.ok !== undefined;
  const ready = !hasResult && !!result?.ticket && !expired && evidence !== "unsupported";
  const issue =
    failure ||
    catalogError ||
    (chat &&
      menu &&
      !listed &&
      (!menu.models.length
        ? "codexOauth.noModels"
        : chatModel
          ? "codexOauth.missing"
          : "codexOauth.chooseModel"));
  const showModel = chat && !busy && !ready && !hasResult;
  return (
    <div className="min-w-0 space-y-3 p-4 text-sm sm:p-5">
      <div className="flex flex-wrap items-center justify-between gap-2" role="status">
        <h4
          className={cn(
            "flex items-center gap-2 font-semibold",
            result?.ok && "text-emerald-700 dark:text-emerald-400",
          )}
        >
          {result?.ok && <CheckCircle2 className="size-5" />}
          {result?.ok
            ? t("codexOauth.success", { mode: t(chat ? "codexOauth.explicitTest" : modes[mode].label) })
            : t(chat ? "codexOauth.explicitTest" : modes[mode].label)}
        </h4>
        {result?.latencyMs != null && (
          <span className="flex items-center gap-1 text-xs text-muted-foreground">
            <Clock3 className="size-4" />
            {t("codexOauth.seconds", { value: (result.latencyMs / 1000).toFixed(1) })}
          </span>
        )}
      </div>
      {showModel && (
        <div className="flex flex-wrap items-center gap-2">
          <label className="image-field min-w-0 flex-auto">
            <span>{t("codexOauth.chatModel")}</span>
            <select
              value={chatModel}
              disabled={waiting || !!fixedModel || !menu?.models.length}
              aria-invalid={!!menu && !listed}
              onChange={(e) => {
                clear();
                setSelected(e.target.value);
              }}
            >
              {!listed && (
                <option value={chatModel} disabled>
                  {chatModel || t(waiting ? "codexOauth.loading" : "codexOauth.chooseModel")}
                </option>
              )}
              {menu?.models.map((m) => (
                <option key={m} value={m}>
                  {m}{selectedImage === "gpt-image-2" && menu?.verification?.[m]?.http.state === "supported" &&
                    catalogTime + (menu.verification[m].http.remainingMs ?? 0) > now
                    ? " · " + t("codexOauth.evidence_supported") : ""}
                </option>
              ))}
            </select>
          </label>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={waiting}
            onClick={() => {
              clear();
              setMenu(undefined);
              setCatalogError("");
              setRefresh((v) => v + 1);
            }}
          >
            <RefreshCw className={cn("mr-1.5 size-4", waiting && "animate-spin")} />
            {t("codexOauth.refresh")}
          </Button>
        </div>
      )}
      {chat && verification && !hasResult && !result && (
        <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs tabular-nums text-muted-foreground">
          <span>HTTP · {verificationText("http")}</span>
          {values.codexWebsocketEnabled && <span>WebSocket · {verificationText("ws")}</span>}
        </div>
      )}
      <label className="image-field min-w-0">
        <span>{t("codexOauth.probeImageModel")}</span>
        <select
          value={selectedImage}
          disabled={busy}
          onChange={(e) => {
            clear();
            setSelectedImage(e.target.value);
          }}
        >
          {["gpt-image-2", "gpt-image-2.6-flare", "gpt-image-2.6-sunburst"].map((id) => (
            <option key={id} value={id}>{id}</option>
          ))}
        </select>
      </label>
      {selectedImage !== "gpt-image-2" && (
        <p className="text-sm text-muted-foreground">{t("codexOauth.probeOnly")}</p>
      )}
      {!!model && (
        <div className="flex min-w-0 flex-wrap items-center gap-2 break-all font-mono text-[13px]">
          {model !== imageModel && (
            <>
              <span>{model}</span>
              <ArrowRight className="size-4 text-muted-foreground" />
            </>
          )}
          <span>{imageModel}</span>
        </div>
      )}
      {busy && (
        <div role="status" className="flex items-center gap-2 text-sm">
          <LoaderCircle className="size-4 animate-spin" />
          {t(generating ? "codexOauth.generating" : "codexOauth.probeBusy")} {duration(now - started)}
        </div>
      )}
      {issue && (
        <p
          className="rounded-md bg-destructive/10 p-3 break-words text-sm text-red-800 dark:text-red-300"
          role="alert"
        >
          {t(issue, { model })}
        </p>
      )}
      {!issue && !busy && !hasResult && (
        <div className="space-y-2 text-xs leading-5 text-muted-foreground">
          {!result && (
            <p className="flex items-start gap-2 rounded-md bg-muted/50 p-3">
              <Info className="mt-0.5 size-4 shrink-0" />
              {t(
                chat
                  ? "codexOauth.chatTestNote"
                  : mode === "images"
                    ? "codexOauth.directNote"
                    : "codexOauth.bridgeNote",
              )}
            </p>
          )}
          {result && !result.active && <p>{t("codexOauth.probeTemporary")}</p>}
          {ready && (
            <>
              <p className="flex items-center gap-1.5 font-medium text-emerald-700 dark:text-emerald-400">
                <CheckCircle2 className="size-4" />
                {t("codexOauth.ready")}
              </p>
              {shareUrl && (
                <div className="flex flex-wrap gap-3">
                  <label className="image-field min-w-0 flex-1">
                    <span>{t("codexOauth.target")}</span>
                    <select value={local ? "local" : "share"} onChange={e => setLocal(e.target.value === "local")}>
                      <option value="share">{t("codexOauth.shareRun")}</option>
                      <option value="local">{t("codexOauth.localRun")}</option>
                    </select>
                  </label>
                  {onShare && <label className="image-field min-w-0 flex-1">
                    <span>{t("codexOauth.testAction")}</span>
                    <select value={shareAction} onChange={e => setShareAction(e.target.value as typeof shareAction)}>
                      {chat ? <>
                        <option value="explicit">{t("codexOauth.explicitTest")}</option>
                        {auto && <option disabled={!supported} value="auto">{t("codexOauth.chatImageAutoInject")}</option>}
                      </> : <>
                        <option value="generate">{t("codexOauth.generate")}</option>
                        <option value="edit">{t("codexOauth.edit")}</option>
                      </>}
                    </select>
                  </label>}
                </div>
              )}
              <p className="rounded-md bg-amber-50 p-3 text-amber-900 dark:bg-amber-950/50 dark:text-amber-200">
                {onShare ? t("codexOauth.shareCost") : <>{t("codexOauth.localNote")} {t("codexOauth.probeCost")}</>}
              </p>
            </>
          )}
          {expired && <p role="status">{t("codexOauth.expired")}</p>}
        </div>
      )}
      {result && hasResult && <ImageResult result={result} />}
      {result && (!hasResult || (auto && result.ok)) && (
        <div className="space-y-1 text-xs leading-5 text-muted-foreground">
          <p role="status">
            {t("codexOauth.evidence_" + evidence)}
            {evidenceEnd > now &&
              " · " + t("codexOauth.remaining", { time: duration(evidenceEnd - now) })}
          </p>
          {auto && <p>{t(supported ? "codexOauth.sharePending" : "codexOauth.autoPending")}</p>}
          {handoff && !onShare ? (
            <a
              className="inline-flex items-center gap-1 font-medium text-blue-700 dark:text-blue-300 underline underline-offset-2"
              href={handoff}
              target="_blank"
              rel="noopener noreferrer"
            >
              {t("codexOauth.goShare")}
              <ExternalLink className="size-3.5" />
            </a>
          ) : (
            auto && supported && !shareId && <p>{t("codexOauth.noShare")}</p>
          )}
        </div>
      )}
      {!busy && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border pt-3">
          {ready ? (
            <>
              <Button type="button" variant="ghost" size="sm" onClick={clear}>
                {t("common.cancel")}
              </Button>
              <span className="text-xs tabular-nums text-muted-foreground">
                {t("codexOauth.confirmTime", { time: duration(ticketEnd - now) })}
              </span>
              {onShare && shareUrl && shareAction === "auto" && !supported ? (
                <span role="status">{t("codexOauth.autoPending")}</span>
              ) : onShare && shareUrl ? (
                <Button asChild><a href={shareUrl} target="_blank" rel="noopener noreferrer">
                  {t("codexOauth.openShare")}<ExternalLink className="ml-1 size-4" />
                </a></Button>
              ) : (
                <Button type="button" onClick={() => void run(result?.ticket)}>
                  {t("codexOauth.probeRun")}
                </Button>
              )}
            </>
          ) : (
            <>
              {chat && hasResult && !fixedModel ? (
                <Button type="button" variant="ghost" size="sm" onClick={clear}>
                  {t("codexOauth.changeModel")}
                </Button>
              ) : (
                <span className="text-xs text-muted-foreground">{t("codexOauth.savedOnly")}</span>
              )}
              <Button
                type="button"
                variant={hasResult ? "outline" : "default"}
                disabled={chat && !listed}
                onClick={() => void run()}
              >
                {t(result || failure ? "codexOauth.recheck" : "codexOauth.check")}
              </Button>
            </>
          )}
        </div>
      )}
    </div>
  );
}

function LocalHistory({provider, revision}: {provider: string; revision?: number}) {
  const { t } = useTranslation();
  const [history,setHistory] = useState<CodexImageHistory[]>();
  const [failed,setFailed] = useState(false);
  const [loading,setLoading] = useState(false);
  async function load() {
    if (loading) return;
    setLoading(true);
    setFailed(false);
    try { setHistory((await providersApi.codexImageHistory(provider,revision)).history ?? []); }
    catch { setFailed(true); }
    finally { setLoading(false); }
  }
  return <div className="border-t border-border px-4 py-2 text-xs">
    <Button type="button" variant="ghost" size="sm" disabled={loading} onClick={() => void load()}>
      {t("codexOauth.history")}<RefreshCw className={cn("ml-2 size-3",loading && "animate-spin")} />
    </Button>
    {failed && <p role="alert">{t("codexOauth.checkFailed")}</p>}
    {history && !failed && <div className="space-y-2 py-2">
      <p className="text-muted-foreground">{t("codexOauth.localNote")}</p>
      {!history.length && <p>{t("codexOauth.noHistory")}</p>}
      {history.map(row => <div key={row.requestId} className="break-all rounded-md bg-muted/50 p-2">
        <p>{new Date(row.time).toLocaleString()} · {t(modes[row.mode].label)} · HTTP {row.http} · {t("codexOauth.status_" + row.status)}</p>
        <p>{[row.model,row.imageModel].filter(Boolean).join(" → ")}</p>
        <code className="text-muted-foreground">{row.requestId}</code>
      </div>)}
    </div>}
  </div>;
}

export function CodexImageTests(props: ProbeProps) {
  const { t } = useTranslation();
  const id = useId();
  const { values, providerId, dirty } = props;
  const api = values.codexImagesApiEnabled;
  const current = values.codexImageTransport === "images" ? "images" : "images-bridge";
  const [mode, setMode] = useState<CodexProbeMode>(api ? current : "chat");
  const { busy } = props;
  return (
    <section className="codex-images min-w-0 rounded-lg border border-border" aria-labelledby={id}>
      <header className="flex flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3">
        <h3 id={id} className="flex items-center gap-2 text-sm font-semibold">
          <FlaskConical className="size-4" />
          {t("codexOauth.tests")}
        </h3>
        <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <ShieldCheck className="size-4 shrink-0" />
          {t("codexOauth.free")}
        </p>
      </header>
      <div className="image-tests">
        <div role="group" aria-label={t("codexOauth.tests")} className="image-modes">
          {(Object.keys(modes) as CodexProbeMode[]).map((key) => {
            const Icon = modes[key].icon;
            const enabled = key === "chat" ? values.codexChatImageMode !== "disabled" : api;
            return (
              <button
                key={key}
                type="button"
                aria-pressed={key === mode}
                disabled={!providerId || dirty || busy || !enabled}
                onClick={() => setMode(key)}
                className={cn(
                  "image-mode rounded-md p-2 text-sm focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring disabled:opacity-50",
                  key === mode ? "bg-primary/10 text-blue-700 dark:text-blue-300" : "hover:bg-muted",
                )}
              >
                <Icon className="size-4" aria-hidden />
                <span className="font-medium">{t(modes[key].label)}</span>
                <span className={cn("text-xs", key !== mode && "text-muted-foreground")}>
                  {t(
                    !enabled
                      ? "codexOauth.chatOff"
                      : key === "chat"
                        ? "codexOauth.explicit"
                        : key === current
                          ? "codexOauth.current"
                          : "codexOauth.temporary",
                  )}
                </span>
                {key === mode && <ChevronRight className="size-4" aria-hidden />}
              </button>
            );
          })}
        </div>
        {providerId && !dirty ? (
          (Object.keys(modes) as CodexProbeMode[]).map((key) => (
            <Probe key={key} {...props} providerId={providerId} mode={key} active={mode === key} />
          ))
        ) : (
          <p className="self-center p-4 text-sm text-muted-foreground">
            {t(providerId ? "codexOauth.saveChanges" : "codexOauth.probeSave")}
          </p>
        )}
      </div>
      {providerId && !dirty && <LocalHistory provider={providerId} revision={props.revision} />}
    </section>
  );
}
