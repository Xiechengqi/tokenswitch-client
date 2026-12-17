import { useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { ExternalLink, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useWorkspaceCommand, useWorkspaceScope } from "@/lib/workspaceScope";
import type { ProviderResource } from "@/lib/api/providers";
import {
  accountAction, discoverBilling, type AccountView, type Billing, type Discovery,
  type LocalPeriod, type NamedResource, type Report, type ProbeKind, type ProbeResult,
} from "@/lib/api/openaiAccount";
import { ProviderAccountOpsCard } from "./ProviderAccountOpsCard";

const number = (value?: number | null) => value == null ? "—" : value.toLocaleString();
const money = (value?: number | null) => value == null ? "—" :
  value > 0 && value < 0.0001 ? "<$0.0001" :
    value.toLocaleString("en-US", { style: "currency", currency: "USD", maximumFractionDigits: 4 });
const date = (ms?: number | null) => ms ? new Date(ms).toLocaleString() : "—";
const seconds = (s?: number | null) => date(s ? s * 1000 : null);
const label = (item: NamedResource) => item.name ? item.name + " · " + item.id : item.id;
const box = "min-w-0 space-y-3 rounded-lg border p-3 text-sm [overflow-wrap:anywhere]";
const muted = "text-xs leading-relaxed text-muted-foreground";
const warning = "text-xs leading-relaxed text-amber-700 dark:text-amber-400";
const selector = "block w-full min-w-0 truncate rounded-md border bg-background px-2 py-2 text-sm";

function useText() {
  const { t } = useTranslation();
  return (key: string) => t("openaiAccount." + key, { defaultValue: t("openaiAccount.unavailable") });
}

function useAccount(resource: ProviderResource) {
  const scope = useWorkspaceScope();
  const allowed = useWorkspaceCommand("openai_api_account");
  return useQuery({
    queryKey: ["openai-api-account", scope.role, scope.leaseId, scope.configDir, resource.provider.id,
      resource.revision, resource.runtime?.runtimeFingerprint],
    queryFn: ({ signal }) => accountAction<AccountView>(resource, "status", {}, signal),
    enabled: allowed && !!resource.runtime && resource.profileId === "codex.openai_api_key",
    staleTime: 15000, refetchInterval: 30000, gcTime: 0, retry: false,
  });
}

function estimate(period: LocalPeriod, text: ReturnType<typeof useText>) {
  if (!period.requests && !period.tokens) return "";
  if (period.estimatedUsd == null) return text("unpriced");
  return text(period.unpricedRecords || period.pricedRequests < period.requests ? "partial" : "estimate") + " " + money(period.estimatedUsd);
}

function currentBilling(view: AccountView) {
  const data = view.official?.data;
  return data && new Date(data.asOf).toISOString().slice(0, 10) === new Date().toISOString().slice(0, 10)
    ? data : null;
}

export function OpenAiApiSummary({ resource }: { resource: ProviderResource }) {
  const { data } = useAccount(resource);
  const text = useText();
  if (!data) return null;
  const { billing, inference, catalog } = data.signals;
  const report = currentBilling(data);
  const key = report?.costs.key;
  const local = data.local?.month;
  const issue = billing || (inference?.status !== "ok" && inference);
  return (
    <div className="flex min-w-0 flex-col items-end gap-1 text-right text-xs tabular-nums text-muted-foreground">
      {issue ? <span className={warning} title={date(issue.at)}>{text(issue.status)}</span>
        : inference ? <span title={date(inference.at)}>{text("inferenceOk")}</span> : null}
      {catalog && <span title={date(catalog.at)}>{catalog.status === "ok"
        ? text("models") + " " + number(catalog.count) : text("catalog") + " · " + text(catalog.status)}</span>}
      {report && (report.key.status === "inactive" || report.key.ownerAccess === "inactive") &&
        <span className={warning}>{text("key_inactive")}</span>}
      {key?.month ? <span>{text("officialMonth")} {money(key.month.usd)}
        {key.remainingUsd != null && " · " + text("remaining") + " " + money(key.remainingUsd)}</span>
        : local ? <span>{text("localMonth")} <span title={number(local.tokens)}>{new Intl.NumberFormat("en", {notation:"compact", maximumFractionDigits:2}).format(local.tokens)}</span> {text("tokens")} · {estimate(local, text)}</span> : null}
      {key?.limitStatus === "enforcing" && <span className={warning}>{text("blocking")}</span>}
      {data.official?.lastError && <span className={warning}>{text("stale")}</span>}
    </div>
  );
}

function LocalReport({ data }: { data: AccountView }) {
  const text = useText();
  return (
    <section className={box}>
      <h3 className="font-medium">{text("local")} · UTC</h3>
      {data.local ? (["today", "month"] as const).map(key => {
        const period = data.local![key];
        return <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 tabular-nums" key={key}>
          <span className={muted}>{text(key)}</span>
          <span>{number(period.tokens)} {text("tokens")}</span>
          <span>{number(period.requests)} {text("requests")}</span>
          <span>{estimate(period, text)}</span>
          {!!period.missingUsage && <span className={warning}>{text("incomplete")}</span>}
        </div>;
      }) : <p className={muted}>{text("unavailable")}</p>}
      <p className={muted}>{text("localNote")}</p>
    </section>
  );
}

function Limits({ data }: { data: AccountView }) {
  const text = useText();
  const now = Date.now();
  const rows = data.signals.models.filter(row => row.at + 900000 > now);
  return <section className={box}>
    <h3 className="font-medium">{text("limits")}</h3>
    {!rows.length && <p className={muted}>{text("noSamples")}</p>}
    {rows.map(row => (
      <div key={row.model} className="space-y-1.5">
        <div className="flex flex-wrap items-baseline justify-between gap-1">
          <bdi>{row.model}</bdi>
          <span className={muted}>{row.processingMs != null && row.processingMs + " ms · "}{date(row.at)}</span>
        </div>
        {row.limits.filter(w => (w.resetAt ?? row.at + 60000) > now).map(w => (
          <div key={w.kind} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs tabular-nums">
            <span>{text(w.kind)}</span>
            {w.limit != null && w.limit > 0 && w.remaining != null &&
              <progress className="h-1.5 w-20 accent-primary" max={w.limit} value={w.remaining} aria-label={text(w.kind)} />}
            <span>{number(w.remaining)} / {number(w.limit)}</span>
            {w.resetAt && <span className={muted}>{text("resets")} {date(w.resetAt)}</span>}
          </div>
        ))}
      </div>
    ))}
    <p className={muted}>{text("limitNote")}</p>
  </section>;
}

function OfficialReport({ data }: { data: Billing }) {
  const text = useText();
  const { key, usage } = data;
  const usageValue = (report: Report, period: "today" | "month", field: "tokens" | "count") =>
    report.error ? text(report.error) : number(report[period]?.[field]);
  return <>
    <div className="space-y-1 text-xs leading-relaxed">
      <p>{text("organization")} · {label(data.organization)}</p>
      <p>{text("project")} · {label(data.project)}</p>
      <p>{text("key")} · {label(key)} · {text(key.status)}</p>
      <p>{text(key.ownerType)} · {key.owner || "—"} · {text("access")} {text(key.ownerAccess)}</p>
      <p>{text("created")} {seconds(key.createdAt)} · {text("lastUsed")} {seconds(key.lastUsedAt)}</p>
      <p>{text("expires")} {seconds(key.expiresAt)}</p>
    </div>
    <div className="grid grid-cols-1 gap-2 md:grid-cols-3">
      {(["key", "project", "organization"] as const).map(scope => {
        const c = data.costs[scope];
        return <div key={scope} className="min-w-0 space-y-1 rounded-md bg-muted/50 p-2.5 text-xs tabular-nums">
          <h4 className="font-medium">{text(scope)}</h4>
          {c.error ? <p className={warning}>{text(c.error)}</p> : <>
            <p>{text("today")} {money(c.today?.usd)}</p>
            <p>{text("month")} {money(c.month?.usd)}</p>
          </>}
          <p>{text("limit")} {c.limitUsd == null ? text(c.limitStatus) : money(c.limitUsd)}</p>
          {c.remainingUsd != null && <p>{text("remaining")} {money(c.remainingUsd)}</p>}
          {c.limitUsd != null && <p className={c.limitStatus === "enforcing" ? warning : muted}>
            {c.limitStatus === "enforcing" ? text("blocking") : c.limitStatus === "inactive" ? text("notBlocking") : text("unknown")}
          </p>}
        </div>;
      })}
    </div>
    <div className="grid grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_minmax(0,1fr)] gap-2 text-xs tabular-nums">
      <span>{text("officialUsage")}</span><span>{text("today")}</span><span>{text("month")}</span>
      {(["tokens", "completions", "images", "searches"] as const).map(key => {
        const report = key === "tokens" ? usage.completions : usage[key];
        const field = key === "tokens" ? "tokens" : "count";
        return <div key={key} className="contents">
          <span>{text(key)}</span>
          <span>{usageValue(report, "today", field)}</span>
          <span>{usageValue(report, "month", field)}</span>
        </div>;
      })}
    </div>
    {data.projectRates?.length ? (
      <details className="text-xs">
        <summary className="cursor-pointer">{text("projectRates")} · {data.projectRates.length}</summary>
        <div className="mt-2 grid max-h-48 grid-cols-[minmax(0,2fr)_repeat(3,minmax(0,1fr))] gap-1 overflow-y-auto tabular-nums">
          <span>{text("models")}</span><span>{text("requests")}</span><span>{text("tokens")}</span><span>{text("images")}</span>
          {data.projectRates.map((rate, index) => <div className="contents" key={rate.model + index}>
            <span>{rate.model}</span><span>{number(rate.requests)}</span><span>{number(rate.tokens)}</span><span>{number(rate.images)}</span>
          </div>)}
        </div>
      </details>
    ) : data.projectRates === null && <p className={muted}>{text("projectRates")} · {text("unavailable")}</p>}
    <p className={muted}>{text("officialNote")}</p>
  </>;
}
type Run = (action: string, task: () => Promise<void>) => void;
function BillingSetup({ resource, run, busy, done }: {
  resource: ProviderResource; run: Run; busy: boolean; done: () => void;
}) {
  const text = useText();
  const input = useRef<HTMLInputElement>(null);
  const [discovery, setDiscovery] = useState<Discovery>();
  const [projectId, setProject] = useState("");
  const [keys, setKeys] = useState<NamedResource[]>([]);
  const [keyId, setKey] = useState("");
  const discover = () => run("discover", async () => {
    const secret = input.current?.value.trim();
    if (!secret?.startsWith("sk-admin-")) throw new Error("invalid_admin_key");
    if (input.current) input.current.value = "";
    setDiscovery(await discoverBilling(resource, secret));
  });
  const select = (id: string) => {
    setProject(id);
    setKey("");
    setKeys([]);
    if (!id || !discovery) return;
    run("keys", async () => {
      const result = await accountAction<{ keys: NamedResource[] }>(resource, "keys", {
        projectId: id, challenge: discovery.challenge,
      });
      setKeys(result.keys);
      if (!result.keys.length) throw new Error("key_mismatch");
    });
  };
  return (
    <div className="space-y-2 rounded-md bg-muted/40 p-3">
      <p className={muted}>{text("setupNote")}</p>
      {!discovery ? <>
        <Input ref={input} type="password" autoComplete="new-password" spellCheck={false}
          disabled={busy} maxLength={256} aria-label={text("adminKey")} placeholder={text("adminKey")}
          onKeyDown={e => { if (e.key === "Enter") { e.preventDefault(); discover(); } }} />
        <Button type="button" size="sm" disabled={busy} onClick={discover}>{text("discover")}</Button>
      </> : <>
        <p>{text("organization")} · {label(discovery.organization)}</p>
        <select className={selector} aria-label={text("project")} value={projectId}
          disabled={busy} onChange={e => select(e.target.value)}>
          <option value="">{text("chooseProject")}</option>
          {discovery.projects.map(item => <option key={item.id} value={item.id}>{label(item)}</option>)}
        </select>
        <select className={selector} aria-label={text("key")} value={keyId}
          disabled={busy || !keys.length} onChange={e => setKey(e.target.value)}>
          <option value="">{text("chooseKey")}</option>
          {keys.map(item => <option key={item.id} value={item.id}>{label(item)} · {seconds(item.createdAt)}</option>)}
        </select>
        <p className={muted}>{text("verifyNote")}</p>
        <Button type="button" size="sm" disabled={busy || !keyId}
          onClick={() => run("bind", async () => {
            await accountAction(resource, "bind", { projectId, keyId, challenge: discovery.challenge });
            done();
            await accountAction(resource, "sync");
          })}>{text("bind")}</Button>
      </>}
      <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={done}>{text("cancel")}</Button>
    </div>
  );
}

type FeatureProps = { resource: ProviderResource; data: AccountView; busy: boolean; run: Run };

function CapabilityTest({ resource, data, busy, run }: FeatureProps) {
  const text = useText();
  const info = data.capabilities;
  const [model, setModel] = useState(info?.model ?? "");
  const [kind, setKind] = useState<ProbeKind>("text");
  const [confirming, setConfirming] = useState(false);
  const [result, setResult] = useState<ProbeResult>();
  if (!info) return null;
  const current = info.model === model.trim();
  const disabled = busy || !model.trim() || (current && (!info.permitted || !info.features || (kind === "structured" && !info.features.structured)));
  const reset = () => { setResult(undefined); setConfirming(false); };
  return <section className={box}>
    <h3 className="font-medium">{text("featureTitle")}</h3>
    <p className={muted}>{text("featureNote")}</p>
    <div className="grid min-w-0 gap-2 sm:grid-cols-2">
      <Input aria-label={text("probeModel")} maxLength={128} disabled={busy || info.fixed} value={model}
        onChange={e => { reset(); setModel(e.target.value); }} />
      <select aria-label={text("probeKind")} className={selector} disabled={busy} value={kind}
        onChange={e => { reset(); setKind(e.target.value as ProbeKind); }}>
        {(["text", "function", "structured"] as const).map(k => <option key={k} value={k}>{text("probe_" + k)}</option>)}
      </select>
    </div>
    {current && info.features && <div className={muted}>
      <p>{text("featureLimits")} · {number(info.features.context)} / {number(info.features.output)}</p>
      {!!info.efforts.length && <p>{info.efforts.join(" · ")}</p>}
    </div>}
    {!busy && disabled && <p className={warning}>{text("probe_denied")}</p>}
    {confirming ? <>
      <p className={warning}>{text("probeExplain")}</p>
      <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" disabled={disabled} onClick={() => {
          reset();
          run("probe", async () => setResult(await accountAction<ProbeResult>(resource, "probe", {
            probe: { model: model.trim(), kind, confirmCharge: true },
          })));
        }}>{text("probeConfirm")}</Button>
        <Button type="button" size="sm" variant="ghost" onClick={reset}>{text("cancel")}</Button>
      </div>
    </> : <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={() => setConfirming(true)}>{text("probeStart")}</Button>}
    {result && <p role="status" className={result.verified ? muted : warning}>
      {text(result.verified ? "probePass" : "probeFail")} · HTTP {result.httpStatus} · {number(result.elapsedMs)} ms
      {result.tokens != null && " · " + number(result.tokens) + " Token"}
    </p>}
  </section>;
}

function FeaturePolicy({ resource, data, busy, run }: FeatureProps) {
  const text = useText();
  const [index, setIndex] = useState(0);
  const rows = data.policy?.rows;
  const row = rows?.[index];
  const [draft, setDraft] = useState<typeof row>();
  if (!rows || !row || !data.policy) return null;
  const { revision } = data.policy;
  const allow = draft?.scope === row.scope ? draft.allow : row.allow;
  return <section className={box}>
    <h3 className="font-medium">{text("featurePolicy")}</h3>
    <select aria-label={text("featurePolicy")} value={index} className={selector} disabled={busy}
      onChange={e => { setDraft(undefined); setIndex(Number(e.target.value)); }}>
      {rows.map((r, i) => <option key={r.scope} value={i}>{r.share} · {r.email}</option>)}
    </select>
    <div className="grid gap-2 sm:grid-cols-2">
      {(["audio", "video", "persistent", "background"] as const).map(k => <label key={k} className="flex items-center gap-2">
        <input type="checkbox" disabled={busy} checked={allow[k]} onChange={e =>
          setDraft({ ...row, allow: { ...allow, [k]: e.target.checked } })} />{text("feature_" + k)}
      </label>)}
    </div>
    <p className={muted}>{text("featurePolicyNote")}</p>
    <Button type="button" size="sm" variant="outline" disabled={busy || draft?.scope !== row.scope}
      onClick={() => run("policy", async () => {
        await accountAction(resource, "policy", { policy: { revision, scope: row.scope, allow } });
        setDraft(undefined);
      })}>{text("featureSave")}</Button>
  </section>;
}

function AccountPanel({ resource }: { resource: ProviderResource }) {
  const text = useText();
  const { data, isError, refetch } = useAccount(resource);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [setup, setSetup] = useState(false);
  const [removing, setRemoving] = useState(false);
  const run: Run = async (action, task) => {
    if (busy) return;
    setBusy(action);
    setError("");
    try {
      await task();
    } catch (cause) {
      const code = cause instanceof Error ? cause.message : "";
      setError(/^[a-z_]+$/.test(code) ? code : "unavailable");
    } finally {
      if (["catalog", "sync", "bind", "disable", "policy", "probe"].includes(action)) await refetch();
      setBusy("");
    }
  };
  if (!data) return <p className={muted}>{text(isError ? "unavailable" : "loading")}</p>;
  const { catalog, inference, billing, organizationHint } = data.signals;
  const official = data.official;
  const current = currentBilling(data);
  return <div className="space-y-3">
    <section className={box}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-medium">{text("inference")}{organizationHint && " · " + organizationHint}</h3>
        <Button type="button" size="sm" variant="outline" disabled={!!busy}
          onClick={() => run("catalog", () => accountAction(resource, "catalog"))}>
          <RefreshCw className={busy === "catalog" ? "mr-1 size-3 animate-spin" : "mr-1 size-3"} />
          {text("verify")}
        </Button>
      </div>
      <p className={inference && inference.status !== "ok" ? warning : muted}>
        {inference ? text(inference.status === "ok" ? "inferenceOk" : inference.status) + " · " + date(inference.at) : text("notObserved")}
      </p>
      {billing && billing.status !== inference?.status && <p className={warning}>{text(billing.status)} · {date(billing.at)}</p>}
      <p className={catalog && catalog.status !== "ok" ? warning : muted}>
        {text("catalog")} · {!catalog ? text("unchecked") :
          (catalog.status === "ok" ? number(catalog.count) + " " + text("models") + " · " + catalog.model +
            " " + text(catalog.visible ? "visible" : "hidden") :
            text(catalog.status === "forbidden" ? "catalogForbidden" : catalog.status)) + " · " + date(catalog.at)}
      </p>
      <p className={muted}>{text("catalogNote")}</p>
      <div className="flex flex-wrap gap-x-4 gap-y-2 text-xs">
        {(["billing", "grants"] as const).map(key => (
          <a key={key} className="inline-flex items-center gap-1 text-primary hover:underline"
            href={"https://platform.openai.com/settings/organization/billing" + (key === "grants" ? "/credit-grants" : "")}
            target="_blank" rel="noopener noreferrer">{text(key)}<ExternalLink size={12} /></a>
        ))}
      </div>
      {busy === "catalog" && <p role="status" className={muted}>{text("loading")}</p>}
    </section>
    <CapabilityTest data={data} resource={resource} run={run} busy={!!busy} />
    <FeaturePolicy key={data.policy?.revision} data={data} resource={resource} run={run} busy={!!busy} />
    <LocalReport data={data} />
    <Limits data={data} />
    <section className={box}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-medium">{text("official")} · UTC</h3>
        {data.enabled && <Button type="button" size="sm" variant="outline" disabled={!!busy}
          onClick={() => run("sync", () => accountAction(resource, "sync"))}>{text("sync")}</Button>}
      </div>
      <p className={muted}>{text("billingNote")}</p>
      {official?.lastError && <p role="alert" className={warning}>
        {text("stale")} · {text(official.lastError)} · {date(official.lastAttempt)}
      </p>}
      {current ? <>
        <p className={muted}>{text("lastSync")} {date(current.asOf)}</p>
        <OfficialReport data={current} />
      </> : data.enabled && <p className={muted}>{text("pending")}</p>}
      {setup ? <BillingSetup resource={resource} run={run} busy={!!busy}
        done={() => { setSetup(false); setError(""); }} /> : removing ? <div>
        <p className={warning}>{text("confirmRemove")}</p>
        <Button type="button" size="sm" variant="destructive" disabled={!!busy}
          onClick={() => run("disable", async () => {
            await accountAction(resource, "disable");
            setRemoving(false);
          })}>{text("remove")}</Button>
        <Button type="button" size="sm" variant="ghost" disabled={!!busy}
          onClick={() => setRemoving(false)}>{text("cancel")}</Button>
      </div> : <div className="flex flex-wrap gap-2">
        <Button type="button" size="sm" variant="outline" disabled={!!busy}
          onClick={() => { setError(""); setSetup(true); }}>{text(data.enabled ? "replace" : "enable")}</Button>
        {data.enabled && <Button type="button" size="sm" variant="ghost" disabled={!!busy}
          onClick={() => setRemoving(true)}>{text("remove")}</Button>}
      </div>}
      {!!busy && busy !== "catalog" && <p role="status" className={muted}>{text("loading")}</p>}
      {(error || isError) && <p role="alert" className={warning}>{text(error || "unavailable")}</p>}
    </section>
  </div>;
}

export function OpenAiApiAccount({ resource, changed }: { resource?: ProviderResource; changed: boolean }) {
  const text = useText();
  const scope = useWorkspaceScope();
  const allowed = useWorkspaceCommand("openai_api_account");
  if (!allowed) return null;
  return <ProviderAccountOpsCard summary={text("summary")} wrapSummary>
    {!changed && resource?.profileId === "codex.openai_api_key" && resource.runtime && resource.credentialConfigured
      ? <AccountPanel key={JSON.stringify([scope.role, scope.leaseId, scope.configDir, resource.provider.id,
        resource.revision, resource.runtime.runtimeFingerprint])} resource={resource} />
      : <p className={muted}>{text("saveFirst")}</p>}
  </ProviderAccountOpsCard>;
}
