import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { invokeCommand } from "@/lib/runtime";
import { Button } from "@/components/ui/button";

type Action = "adopt" | "accept" | "claim" | "makeup" | "depart" | "collect" | "redeem" | "draw" | "eventClaim" | "eventDraw";
type Choice = { action: Action; target: string };
type Policy = {
  daily: boolean; accept: string[]; claim: string[]; eventTasks: string[];
  destination: number | null; collect: boolean; repeat: boolean;
  makeup: boolean; keepCards: number; tiers: string[];
  draws: number; keepChances: number; event: string | null; eventDraws: number; keepEventChances: number;
};
type Task = { code: string; title: string; state: string; current: number | null; target: number | null; locked: boolean; reviewed: boolean; prerequisites: string[]; credit: number | null };
type View = {
  bound: boolean; refreshDue: boolean; revision: number; version: number; nextAt: number; retryAt: number; quotaPending: boolean;
  policy: Policy; lastError: string | null; choices: Choice[];
  snapshot: {
    at: number; missing: string[]; tasks: Task[]; eventTasks: Task[]; event: string | null;
    energy: number | null; streak: number | null; cards: number | null; cycle: string | null;
    tiers: [string, string][]; independentTiers: string[]; days: [string, number][]; canAdopt: boolean; buddy: boolean | null;
    travel: string | null; limited: boolean | null; arrival: number | null; locations: [number, string][];
    chances: number | null; eventChances: number | null;
  };
  history: (Choice & { id: string; at: number; automatic: boolean; outcome: string; reason: string;
    award: { credit: number | null; prize: string | null; balance: number | null; cards: number | null; energy: number | null; chances: number | null } | null })[];
};
const when = (ms: number) => new Date(ms).toLocaleString();
function operationId() {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  // getRandomValues also works for local, non-secure HTTP deployments.
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}
const actionKey = (c: Choice) => c.action + "/" + c.target;

export function WorkBuddyActivities({ account }: { account: ManagedAuthAccount }) {
  const [open, setOpen] = useState(false);
  const { t } = useTranslation();
  return <details className="rounded-md border px-3 py-2" onToggle={(e) => setOpen(e.currentTarget.open)}>
    <summary className="cursor-pointer font-medium">{t("buddyOps.title")}</summary>
    {open && <ActivityPanel account={account} />}
  </details>;
}

function ActivityPanel({ account }: { account: ManagedAuthAccount }) {
  const { t } = useTranslation();
  const tr = (k: string) => t("buddyOps." + k, { defaultValue: t("buddyOps.unknown") });
  const title = (action: Action) => tr(action === "adopt" ? "adoptNow" : action);
  const client = useQueryClient();
  const scope = { accountId: account.id, authIdentityGeneration: account.authIdentityGeneration };
  const key = ["workbuddy-activities", scope];
  const [draft, setDraft] = useState<{ revision: number; policy: Policy }>();
  const [confirm, setConfirm] = useState<{ version: number; choice: Choice; id: string }>();
  const query = useQuery({
    queryKey: key, queryFn: ({ signal }) => invokeCommand<View>("auth_get_activities", scope, { signal }),
    refetchInterval: 30_000, retry: false, gcTime: 0,
  });
  const mutation = useMutation({
    mutationFn: ({ command, fields }: { command: string; fields: Record<string, unknown> }) =>
      invokeCommand<View>(command, { ...scope, ...fields }),
    onMutate: () => client.cancelQueries({ queryKey: key, exact: true }),
    onSuccess: async (data, { command }) => {
      await client.cancelQueries({ queryKey: key, exact: true });
      client.setQueryData(key, data);
      if (command === "auth_set_activity_policy") setDraft(undefined);
      setConfirm(undefined);
    },
    onError: () => { setConfirm(undefined); setDraft(undefined); void query.refetch(); },
    retry: false,
  });
  const view = query.data;
  if (!view) return <p>{t(query.isError ? "workBuddyCheckin.loadError" : "workBuddyCheckin.loading")}</p>;
  const s = view.snapshot;
  const policy = draft?.policy ?? view.policy;
  const yesterday = new Date(s.at + (8 - 24) * 3_600_000).toISOString().slice(0, 10);
  const busy = mutation.isPending;
  const disabled = !view.bound || busy || view.retryAt > Date.now() || account.requiresReauthorization;
  const change = (patch: Partial<Policy>) => {
    setConfirm(undefined);
    setDraft({ revision: draft?.revision ?? view.revision, policy: { ...policy, ...patch } });
  };
  const toggle = (name: "daily" | "collect" | "repeat" | "makeup") =>
    <label className="flex items-center gap-2"><input type="checkbox" checked={policy[name]} disabled={busy}
      onChange={(e) => change({ [name]: e.target.checked })} />{tr(name + "Auto")}</label>;
  const select = (name: "accept" | "claim" | "tiers" | "eventTasks", code: string, label: string) =>
    <label className="inline-flex items-center gap-1"><input type="checkbox" checked={policy[name].includes(code)} disabled={busy}
      onChange={(e) => change({ [name]: e.target.checked ? [...policy[name], code] : policy[name].filter((v) => v !== code) })} />{label}</label>;
  const number = (name: "draws" | "keepChances" | "eventDraws" | "keepEventChances" | "keepCards") =>
    <label className="inline-flex items-center gap-1">{tr(name)}
      <input className="w-16 rounded border bg-background px-1 py-1" type="number" min={0} max={name.startsWith("keep") ? 9999 : 20}
        value={policy[name]} disabled={busy} onChange={(e) => change({ [name]: Math.max(0, Math.min(Number(e.target.max), Math.trunc(Number(e.target.value)))) })} />
    </label>;
  const tasks = (items: Task[], event = false, editable = true) => items.map((task) => <div key={task.code} className="flex flex-wrap items-center justify-between gap-1 border-b py-1.5">
    <span>{task.title || task.code} · {tr(task.state)} {task.current ?? "—"}/{task.target ?? "—"}
      {task.credit != null && <> · {tr("estimate")} {task.credit}</>}{task.locked && " · " + tr("locked")}
      {!!task.prerequisites?.length && " · " + tr("requires") + " " + task.prerequisites.join(", ")}</span>
    <span className="flex flex-wrap gap-2">
      {!task.reviewed || task.code === "first_buddy" ? tr("readOnly") : editable && <>
        {!event && select("accept", task.code, tr("acceptAuto"))}
        {select(event ? "eventTasks" : "claim", task.code, tr("claimAuto"))}
      </>}
    </span>
  </div>);
  const save = () => draft && mutation.mutate({ command: "auth_set_activity_policy", fields: draft });
  return <div className="mt-3 space-y-3 [overflow-wrap:anywhere]">
    <div className="flex flex-wrap items-center gap-2">
      <Button type="button" variant="outline" size="sm" disabled={disabled}
        onClick={() => mutation.mutate({ command: "auth_refresh_activities", fields: { event: true } })}>{tr("refresh")}</Button>
      {s.at > 0 && <span>{when(s.at)}</span>}
      {view.nextAt > Date.now() && <span>{tr("next")} {when(view.nextAt)}</span>}
      {view.refreshDue && <span>{tr("syncPending")}</span>}
      {view.quotaPending && <span>{t("workBuddyCheckin.quotaPending")}</span>}
    </div>
    {mutation.isError && <p role="alert">{t("workBuddyCheckin.actionError")}</p>}
    {view.lastError && <p role="alert">{tr(view.lastError)} {view.retryAt > Date.now() && when(view.retryAt)}</p>}
    {s.missing.length > 0 && <p className="text-amber-700">{tr("partial")} · {s.missing.map(tr).join(", ")}</p>}
    <p className="text-muted-foreground">{tr("hint")}</p>
    {toggle("daily")}
    <details><summary className="cursor-pointer">{tr("tasks")} · {s.missing.includes("tasks") || !s.at ? "—" : s.tasks.length} · {tr("energy")} {s.energy ?? "—"}</summary>
      {tasks(s.tasks)}
    </details>
    <details><summary className="cursor-pointer">{tr("travel")} · {s.buddy === false ? tr(s.canAdopt ? "adoptNow" : "adopt") : tr(s.travel || "unknown")}</summary>
      <div className="mt-2 space-y-2">
        {s.limited && <p>{tr("limited")}</p>}
        {s.arrival && <p>{tr("arrival")} {when(s.arrival)}</p>}
        <label>{tr("departAuto")} <select className="rounded border bg-background p-1" value={policy.destination ?? ""} disabled={busy}
          onChange={(e) => change({ destination: Number(e.target.value) || null })}>
          <option value="">{tr("off")}</option>
          {s.locations.map(([id, label]) => <option key={id} value={id}>{label || id}</option>)}
        </select></label>
        {toggle("collect")}{toggle("repeat")}
      </div>
    </details>
    <details><summary className="cursor-pointer">{tr("streak")} {s.streak ?? "—"} · {tr("cards")} {s.cards ?? "—"}</summary>
      <div className="mt-2 flex flex-wrap items-center gap-2">{toggle("makeup")}{number("keepCards")}</div>
      <div className="my-2 flex flex-wrap gap-2">{s.tiers.map(([tier, status]) => <span key={tier}>
        {select("tiers", tier, tr("redeemAuto") + " " + tier)} · {tr(status)}
      </span>)}</div>
      {!s.cycle && <p>{tr("noCycle")}</p>}
      {s.tiers.some(([tier, state]) => state === "unlocked" && !s.independentTiers?.includes(tier)) && <p>{tr("noIndependence")}</p>}
      {s.days.some(([date, score]) => score === 0 && date === yesterday) && <p>{tr("missed")}</p>}
      <div className="mt-1 flex flex-wrap gap-1">{s.days.map(([day, score]) => <span className="rounded border px-1" key={day}>{day} · {score}</span>)}</div>
    </details>
    <details><summary className="cursor-pointer">{tr("draw")} · {s.chances ?? "—"}</summary>
      <p className="my-2">{tr("limitHint")}</p>
      <div className="flex flex-wrap gap-3">{number("draws")}{number("keepChances")}</div>
    </details>
    <details><summary className="cursor-pointer">{tr("event")} · {s.event ?? "—"} · {s.eventChances ?? "—"}</summary>
      {s.event && <label className="flex gap-2 py-2"><input type="checkbox" disabled={busy} checked={s.event === policy.event}
        onChange={(e) => change({ event: e.target.checked ? s.event : null, eventTasks: [], eventDraws: 0 })} />{tr("enableEvent")}</label>}
      {tasks(s.eventTasks, true, !!s.event && s.event === policy.event)}
      {s.event && s.event === policy.event && <>
        <p className="my-2">{tr("limitHint")}</p>
        <div className="flex flex-wrap gap-3">{number("eventDraws")}{number("keepEventChances")}</div>
      </>}
    </details>
    {draft && (policy.makeup || policy.draws > 0 || policy.eventDraws > 0) && <p className="text-amber-700">{tr("grantWarning")}</p>}
    <div className="flex flex-wrap gap-2">
      <Button type="button" size="sm" onClick={save} disabled={!draft || busy || !view.bound}>{tr("save")}</Button>
      <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => change({
        daily: false, makeup: false, accept: [], claim: [], collect: false, repeat: false, destination: null,
        eventTasks: [], tiers: [], draws: 0, eventDraws: 0, event: null,
      })}>{tr("disable")}</Button>
      {draft && <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => setDraft(undefined)}>{tr("cancel")}</Button>}
    </div>
    {view.choices.length > 0 && <div className="flex flex-wrap gap-1.5">
      {view.choices.map((c) => <Button key={actionKey(c)} type="button" size="sm" variant="outline" disabled={disabled || !!draft}
        onClick={() => setConfirm({ version: view.version, choice: c, id: operationId() })}>
        {title(c.action)} · {c.target}
      </Button>)}
    </div>}
    {confirm && <div className="space-y-2 rounded-md border p-2">
      <p>{title(confirm.choice.action)} · {confirm.choice.target} · {tr("confirmHint")}</p>
      <Button type="button" disabled={disabled || !!draft || confirm.version !== view.version} size="sm" onClick={() =>
        mutation.mutate({ command: "auth_run_activity", fields: { revision: view.revision, version: confirm.version, choice: confirm.choice, operationId: confirm.id } })}>{tr("confirm")}</Button>
      <Button type="button" size="sm" variant="ghost" onClick={() => setConfirm(undefined)}>{tr("cancel")}</Button>
    </div>}
    {view.history.length > 0 && <details>
      <summary className="cursor-pointer">{tr("history")} · {view.history.length}</summary>
      {view.history.map((op) => <p key={op.id} className="border-b py-1.5">
        {when(op.at)} · {tr(op.automatic ? "auto" : "manual")} · {title(op.action)} {op.target} · {tr(op.outcome)}
        {op.award && <> · {op.award.credit ?? "—"} credits {op.award.prize === "unknown" ? tr("unknown") : op.award.prize ?? ""}
          {op.award.balance != null && (op.action === "draw" || op.action === "eventDraw") && <> · {tr("receiptBalance")} {op.award.balance}</>}
          {op.award.prize && <span className="block">{tr("checkOfficial")}</span>}
          {(["energy", "cards", "chances"] as const).map((v) => op.award?.[v] != null && <span key={v}> · {tr(v)} {op.award[v]}</span>)}</>}
        {op.reason !== op.outcome && <> · {tr(op.reason)}</>}
      </p>)}
    </details>}
  </div>;
}
