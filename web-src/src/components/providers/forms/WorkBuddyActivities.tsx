import { useState } from "react";
import { useTranslation } from "react-i18next";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import { invokeCommand } from "@/lib/runtime";
import { CalendarDays, Cat, ClipboardList, Gift, History, RefreshCw, Ticket } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { ActivityCard, ActivitySwitch, OpsHelp } from "./WorkBuddyOpsUi";

type Action = "adopt" | "accept" | "claim" | "makeup" | "depart" | "collect" | "redeem" | "draw" | "eventClaim" | "eventDraw";
type Choice = { action: Action; target: string; requiresAgreement?: boolean };
const firstBuddyTerms = "first-buddy-cn-7a20b855";
const growthCenter = "https://www.workbuddy.cn/profile/growth-center";
type AdoptionStatus = "unknown" | "taskRequired" | "confirmationRequired" | "agreementRequired" | "eligibilityRequired"
  | "acceptanceRequired" | "acceptancePending" | "acceptanceRejected"
  | "agreementUnknown" | "instanceMissing" | "canAttempt" | "ready" | "pending" | "rejected" | "adopted";
type Policy = {
  daily: boolean; accept: string[]; claim: string[]; eventTasks: string[];
  autoAdopt?: boolean; adoptionAgreementConfirmed?: boolean; destination: number | null; collect: boolean; repeat: boolean;
  makeup: boolean; keepCards: number; tiers: string[];
  draws: number; keepChances: number; event: string | null; eventDraws: number; keepEventChances: number;
};
type Task = { code: string; title: string; state: string; current: number | null; target: number | null; locked: boolean; reviewed: boolean; prerequisites: string[]; credit: number | null;
  taskType?: string; description?: string; rewardBuddy?: boolean | null; rewardEnergy?: number | null };
type View = {
  bound: boolean; refreshDue: boolean; revision: number; version: number; nextAt: number; retryAt: number; quotaPending: boolean;
  policy: Policy; lastError: string | null; choices: Choice[];
  adoptionStatus?: AdoptionStatus; agreementVersion?: string;
  snapshot: {
    webTaskState?: string | null; inactiveBuddy?: boolean; agreementChecked?: boolean;
    at: number; missing: string[]; tasks: Task[]; eventTasks: Task[]; event: string | null;
    energy: number | null; streak: number | null; cards: number | null; cycle: string | null;
    tiers: [string, string][]; independentTiers: string[]; days: [string, number][]; canAdopt?: boolean; buddy: boolean | null;
    travel: string | null; limited: boolean | null; arrival: number | null; locations: [number, string][];
    chances: number | null; eventChances: number | null;
  };
  history: (Choice & { id: string; at: number; automatic: boolean; outcome: string; reason: string;
    award: { credit: number | null; prize: string | null; balance: number | null; cards: number | null; energy: number | null; chances: number | null } | null })[];
};
type Activity = "tasks" | "travel" | "streak" | "draw" | "event";
const streakTiers = ["7d", "14d", "28d"];
const activityFor: Record<Action, Activity> = {
  accept: "tasks", claim: "tasks",
  adopt: "travel", depart: "travel", collect: "travel",
  makeup: "streak", redeem: "streak",
  draw: "draw", eventClaim: "event", eventDraw: "event",
};

function automation(policy: Policy): Record<Activity, boolean> {
  return {
    tasks: !!policy.autoAdopt || policy.accept.length + policy.claim.length > 0,
    travel: !!policy.autoAdopt || policy.destination != null || policy.collect,
    streak: policy.daily || policy.makeup || policy.tiers.length > 0,
    draw: policy.draws > 0,
    event: !!policy.event && (policy.eventTasks.length > 0 || policy.eventDraws > 0),
  };
}

function operationId() {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  // getRandomValues also works for local, non-secure HTTP deployments.
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}
const actionKey = (c: Choice) => c.action + "/" + c.target + (c.requiresAgreement ? "/agreement" : "");

export function WorkBuddyActivities({ account }: { account: ManagedAuthAccount }) {
  return <AccountActivities key={JSON.stringify([account.id, account.authIdentityGeneration])} account={account} />;
}

function AccountActivities({ account }: { account: ManagedAuthAccount }) {
  const { t, i18n } = useTranslation();
  const tr = (k: string) => t("buddyOps." + k, { defaultValue: t("buddyOps.unknown") });
  const title = (action: Action) => tr(action === "adopt" ? "adoptNow" : action);
  const client = useQueryClient();
  const scope = { accountId: account.id, authIdentityGeneration: account.authIdentityGeneration };
  const key = ["workbuddy-activities", scope];
  const [draft, setDraft] = useState<{ revision: number; policy: Policy }>();
  const [confirm, setConfirm] = useState<{
    activity: Activity; version: number; revision: number; choice: Choice; operationId: string; agreementConfirmation?: string;
  }>();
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
    onError: () => { setConfirm(undefined); void query.refetch(); },
    retry: false,
  });
  const view = query.data;
  if (!view) return (
    <div className="flex flex-wrap items-center gap-2 text-muted-foreground">
      <h3 className="text-sm font-medium text-foreground">{tr("title")}</h3>
      {tr(query.isError ? "loadError" : "loading")}
      {query.isError && <Button size="sm" type="button" variant="outline" onClick={() => void query.refetch()}>
        {t("workBuddyCheckin.reload")}
      </Button>}
    </div>
  );

  const s = view.snapshot;
  const policy = draft?.policy ?? view.policy;
  const automatic = automation(policy);
  const allStreak = policy.daily && policy.makeup && streakTiers.every((tier) => policy.tiers.includes(tier));
  const canClear = Object.values(automatic).some(Boolean) || !!policy.event || policy.repeat || !!policy.adoptionAgreementConfirmed;
  const adoptionSupported = typeof view.policy.autoAdopt === "boolean";
  const legacyConfirmation = !view.agreementVersion && typeof view.policy.adoptionAgreementConfirmed === "boolean";
  // Activity dates use Beijing time (UTC+8), including yesterday’s makeup eligibility.
  const yesterday = new Date(s.at + (8 - 24) * 3_600_000).toISOString().slice(0, 10);
  const dateTime = new Intl.DateTimeFormat(i18n.language, {
    timeZone: "Asia/Shanghai", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
  });
  const when = (ms: number) => dateTime.format(ms);
  const receiptTime = new Intl.DateTimeFormat(i18n.language, {
    timeZone: "Asia/Shanghai", dateStyle: "medium", timeStyle: "medium", hourCycle: "h23",
  });
  const now = Date.now();
  const nextCheck = view.nextAt > now ? when(view.nextAt) : null;
  const retrying = view.retryAt > now;
  const busy = mutation.isPending;
  const disabled = !view.bound || busy || retrying || account.requiresReauthorization;
  const staleDraft = !!draft && draft.revision !== view.revision;
  const locked = busy || !view.bound || staleDraft;
  const change = (patch: Partial<Policy>) => {
    setConfirm(undefined);
    setDraft({ revision: draft?.revision ?? view.revision, policy: { ...policy, ...patch } });
  };
  const toggle = (name: "daily" | "collect" | "repeat" | "makeup") => (
    <ActivitySwitch label={tr(name + "Auto")} checked={policy[name]} disabled={locked}
      onChange={(checked) => change({ [name]: checked })} />
  );
  const select = (name: "accept" | "claim" | "tiers" | "eventTasks", code: string, label: string, taskName?: string) => (
    <label className="inline-flex cursor-pointer items-center gap-1.5 py-1">
      <Checkbox checked={policy[name].includes(code)} disabled={locked} aria-label={taskName ? `${taskName} · ${label}` : label}
        onCheckedChange={(checked) => change({
          [name]: checked ? [...policy[name], code] : policy[name].filter((v) => v !== code),
        })} />
      {label}
    </label>
  );
  const number = (name: "draws" | "keepChances" | "eventDraws" | "keepEventChances" | "keepCards") => (
    <label className="flex items-center justify-between gap-3">
      {tr(name)}
      <Input type="number" min={0} max={name.startsWith("keep") ? 9999 : 20} className="h-8 min-h-8 w-20 shrink-0 px-2 tabular-nums"
        value={policy[name]} disabled={locked} onChange={(e) => change({
          [name]: Math.max(0, Math.min(Number(e.target.max), Math.trunc(Number(e.target.value)))),
        })} />
    </label>
  );
  const tasks = (items: Task[], event = false) => (
    <div className="divide-y divide-border">
      {items.map((task) => !event && task.code === "first_buddy" && view.agreementVersion ? (
        <div key={task.code} className="space-y-2 py-2 first:pt-0 last:pb-0">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="font-medium">{task.title || tr("firstTitle")}</p>
            <span className="rounded-md bg-muted px-2 py-1 text-xs">{tripSummary()}</span>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="break-words text-muted-foreground">{task.description || tr("firstGoal")}</span>
            {(task.current != null || task.target != null) && <span className="tabular-nums">
              {task.current ?? "—"}/{task.target ?? "—"}
            </span>}
          </div>
          {task.target != null && task.target > 0 && task.current != null &&
            <progress className="block h-1.5 w-full overflow-hidden rounded-full accent-primary"
              aria-label={task.title || tr("firstTitle")} max={task.target} value={task.current} />}
          {(task.credit != null || task.rewardEnergy != null || task.rewardBuddy) &&
            <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
              {tr("firstRewards")}
              {task.credit != null && <span>{task.credit} credits</span>}
              {task.rewardEnergy != null && <span>{tr("energy")} {task.rewardEnergy}</span>}
              {task.rewardBuddy && <span className="inline-flex items-center gap-1"><Cat className="size-3.5" aria-hidden /> Buddy × 1</span>}
            </div>}
          {adoptionControl()}
          {firstHint()}
          {firstTaskActions && actions("tasks")}
        </div>
      ) : (
        <div key={task.code} className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1 py-2 first:pt-0 last:pb-0">
          <div className="min-w-0">
            <p className="font-medium">{task.title || task.code}</p>
            <p className="text-muted-foreground">
              {tr(task.state)}
              {(task.current != null || task.target != null) && <> · {task.current ?? "—"}/{task.target ?? "—"}</>}
              {task.credit != null && <> · {tr("estimate")} {task.credit} credits</>}
              {task.locked && " · " + tr("locked")}
              {!!task.prerequisites?.length && " · " + tr("requires") + " " + task.prerequisites.join(", ")}
            </p>
          </div>
          <div className="flex flex-wrap gap-x-4">
            {task.code === "first_buddy" && adoptionSupported
              ? <span className="text-muted-foreground">{tr("travel")}</span>
              : !task.reviewed || task.code === "first_buddy"
              ? <span className="text-muted-foreground">{tr("readOnly")}</span>
              : (!event || (s.event && s.event === policy.event)) && <>
                {!event && select("accept", task.code, tr("acceptAuto"), task.title || task.code)}
                {select(event ? "eventTasks" : "claim", task.code, tr("claimAuto"), task.title || task.code)}
              </>}
          </div>
        </div>
      ))}
    </div>
  );

  const actionLabel = ({ action, target, requiresAgreement }: Choice) => {
    if (action === "accept" && target === "first_buddy") return tr("firstAccept");
    if (action === "adopt" && requiresAgreement) return tr("reviewAndClaim");
    if (action === "draw") return tr("drawOnce");
    if (action === "adopt" || action === "collect") return title(action);
    const targetName = action === "depart" ? s.locations.find(([id]) => String(id) === target)?.[1]
      : action === "eventClaim" ? s.eventTasks.find((task) => task.code === target)?.title
      : action === "accept" || action === "claim" ? s.tasks.find((task) => task.code === target)?.title
      : target;
    return title(action) + " · " + (targetName || target);
  };
  // Only the server's choices may be submitted. Keep the selected snapshot and
  // policy revision together so a background update cannot change the action.
  const actions = (activity: Activity) => {
    const choices = view.choices.filter((c) => activityFor[c.action] === activity
      || (activity === "tasks" && c.action === "adopt" && !!view.agreementVersion));
    const selected = confirm?.activity === activity ? confirm : null;
    if (!choices.length && !selected) return null;
    const signing = selected?.choice.requiresAgreement === true;
    const stale = selected && (selected.version !== view.version || selected.revision !== view.revision
      || (signing && view.agreementVersion !== firstBuddyTerms)
      || !choices.some((c) => actionKey(c) === actionKey(selected.choice)));
    const submit = () => {
      if (!selected || stale || (signing && selected.agreementConfirmation !== firstBuddyTerms)) return;
      const { operationId, version, revision, choice, agreementConfirmation } = selected;
      mutation.mutate({ command: "auth_run_activity", fields: { operationId, version, revision, choice,
        ...(signing && { agreementConfirmation }) } });
    };
    return (
      <div className="space-y-2 border-t border-border pt-3">
        {selected ? <>
          <p className="font-medium">{actionLabel(selected.choice)}</p>
          {stale ? <p className="text-amber-800 dark:text-amber-300">{tr("changed")}</p>
            : signing ? (
              <div className="space-y-2 rounded-md border bg-muted/40 p-3">
                <p className="break-words font-medium">{tr("firstTerms")} · {account.login || account.displayName || account.id}</p>
                <ol className="list-decimal space-y-1 pl-4 text-muted-foreground">
                  {["termsAccount", "termsReward", "termsStatus", "termsAbuse"].map((k) => <li key={k}>{tr(k)}</li>)}
                </ol>
                <a className="inline-block text-primary underline underline-offset-2" href={growthCenter}
                  target="_blank" rel="noopener noreferrer">{tr("officialGrowth")}</a>
                <label className="flex cursor-pointer items-start gap-2 font-medium">
                  <Checkbox className="mt-0.5" aria-label={tr("agreeFirstTerms")}
                    checked={selected.agreementConfirmation === firstBuddyTerms} disabled={disabled}
                    onCheckedChange={(checked) => setConfirm({ ...selected,
                      agreementConfirmation: checked === true ? firstBuddyTerms : undefined })} />
                  {tr("agreeFirstTerms")}
                </label>
              </div>
            ) : <p className="text-muted-foreground">{tr(selected.choice.action === "adopt" ? "firstConfirm" : "confirmHint")}</p>}
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" disabled={disabled || !!draft || !!stale || (signing && !selected.agreementConfirmation)}
              onClick={submit}>
              {tr(signing ? "agreeAndClaim" : "confirm")}
            </Button>
            <Button type="button" size="sm" variant="ghost" disabled={busy} onClick={() => setConfirm(undefined)}>
              {tr("cancel")}
            </Button>
          </div>
        </> : (
          <div className="flex flex-wrap gap-2">
            {choices.map((c) => <Button key={actionKey(c)} type="button" size="sm" variant="outline"
              className="h-auto min-h-8 max-w-full whitespace-normal"
              disabled={disabled || !!draft || !!confirm || (c.requiresAgreement && view.agreementVersion !== firstBuddyTerms)}
              onClick={() => setConfirm({ activity, version: view.version, revision: view.revision, choice: c, operationId: operationId() })}>
              {actionLabel(c)}
            </Button>)}
          </div>
        )}
      </div>
    );
  };
  const card = (activity: Activity) => ({
    automatic: automatic[activity],
    onClose: () => {
      if (confirm?.activity === activity) setConfirm(undefined);
    },
  });

  const unknown = tr(s.at ? "unknown" : "notSynced");
  // A scheduled refresh can include only one module. An empty, unobserved
  // task list must not be reported as a confirmed count of zero.
  const hasTasks = s.at > 0 && !s.missing.includes("tasks") && (s.tasks.length > 0 || s.energy != null);
  const noEvent = !s.at || s.missing.includes("event") || s.missing.includes("eventTasks") ? unknown : tr("noEvent");
  const adoption = view.adoptionStatus;
  const tripSummary = () => {
    if (!adoptionSupported) {
      return !s.at ? unknown : s.buddy === false ? tr(s.canAdopt ? "adoptNow" : "notAdopted") : s.travel ? tr(s.travel) : unknown;
    }
    switch (adoption) {
      case "adopted": return s.inactiveBuddy ? tr("buddyInactive") : s.at && s.buddy && s.travel ? <>{tr("adopted")} · {tr(s.travel)}</> : tr("adopted");
      case "pending": return tr("adoptionPending");
      case "rejected": return tr("adoptionRejected");
      case "acceptanceRequired": return tr(view.policy.autoAdopt ? "firstAcceptScheduled" : "firstAcceptRequired");
      case "acceptancePending": return tr("firstAcceptPending");
      case "acceptanceRejected": return tr("firstAcceptRejected");
      case "taskRequired": return tr("adoptionTask");
      case "agreementUnknown": return tr("agreementUnknown");
      case "instanceMissing": return tr("instanceMissing");
      case "confirmationRequired": return tr("adoptionConfirm");
      case "agreementRequired": return tr("adoptionAgreement");
      case "eligibilityRequired": return tr("adoptionEligibility");
      case "canAttempt": return tr(view.policy.autoAdopt ? "adoptionAttemptScheduled" : "adoptionAttempt");
      case "ready": return tr(view.policy.autoAdopt ? "adoptionScheduled" : "adoptionReady");
      default: return s.buddy === false ? tr("adoptionUnknown") : unknown;
    }
  };
  const first = s.tasks.find((task) => task.code === "first_buddy");
  const firstTaskActions = !!first && !!view.agreementVersion && adoption !== "adopted";
  // Both cards edit the same account policy, including an unsaved change.
  const adoptionControl = () => adoptionSupported && adoption !== "adopted" && (
    <div className="space-y-1">
      <ActivitySwitch label={tr("autoAdopt")} checked={!!policy.autoAdopt}
        disabled={locked || (adoption === "pending" && !view.policy.autoAdopt)}
        onChange={(autoAdopt) => change({ autoAdopt, ...(!autoAdopt && legacyConfirmation && { adoptionAgreementConfirmed: false }) })} />
      <p className="text-muted-foreground">{tr(adoption === "pending" ? "adoptionPendingHint"
        : adoption === "acceptancePending" ? "firstAcceptPendingHint" : "autoAdoptHint")}</p>
    </div>
  );
  const firstHint = () => {
    const knownTerms = view.agreementVersion === firstBuddyTerms;
    const canSign = knownTerms && view.choices.some((c) => c.requiresAgreement);
    const refreshNeeded = knownTerms && !view.choices.some((c) => c.action === "adopt")
      && (adoption === "ready" || adoption === "canAttempt" || (adoption === "agreementRequired" && s.agreementChecked));
    const webStatus = s.webTaskState;
    const mismatch = webStatus && webStatus !== first?.state && !["unknown", "unavailable"].includes(webStatus);
    const staleAccept = adoption === "acceptanceRequired" && !view.policy.autoAdopt &&
      !view.choices.some((c) => c.action === "accept" && c.target === "first_buddy");
    const hint = refreshNeeded || staleAccept ? "firstRefresh"
      : adoption === "taskRequired" ? "firstUse"
      : adoption === "acceptanceRejected" ? "firstAcceptRetry"
      : adoption === "agreementRequired" ? (canSign ? "firstCheck" : "adoptionAgreementHint")
      : adoption === "agreementUnknown" || adoption === "instanceMissing" || s.inactiveBuddy ? "firstVerify"
      : undefined;
    if (!hint && !mismatch) return null;
    const showWebsite = mismatch || hint === "firstVerify" || hint === "adoptionAgreementHint" || hint === "firstAcceptRetry";
    return (
      <div className="space-y-1 text-muted-foreground">
        {mismatch && <p className="text-amber-800 dark:text-amber-300">
          {t("buddyOps.firstMismatch", { status: tr(webStatus) })}
        </p>}
        {hint && <p>{tr(hint)}</p>}
        {showWebsite && <a className="inline-block text-primary underline underline-offset-2"
          href={growthCenter} target="_blank" rel="noopener noreferrer">{tr("officialGrowth")}</a>}
      </div>
    );
  };
  const drawSummary = (chances: number | null) => s.at && chances != null ? t("buddyOps.remaining", { amount: chances }) : unknown;

  return (
    <section className="space-y-2 pt-1">
      <div className="flex flex-wrap items-center justify-between gap-2 pb-1">
        <div className="flex min-w-0 flex-1 flex-col gap-1 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex items-center gap-1.5">
            <h3 className="text-sm font-semibold">{tr("title")}</h3>
            <OpsHelp description={tr("hint")} />
          </div>
          {s.at > 0 && <span className="tabular-nums text-muted-foreground">{t("buddyOps.synced", { time: when(s.at) })}</span>}
        </div>
        <Button type="button" variant="outline" size="sm" disabled={disabled}
          onClick={() => mutation.mutate({ command: "auth_refresh_activities", fields: { event: true } })}>
          <RefreshCw aria-hidden className={cn("size-3.5", busy && mutation.variables?.command === "auth_refresh_activities" && "motion-safe:animate-spin")} />
          {tr("refresh")}
        </Button>
      </div>
      <div className="flex flex-wrap gap-x-4 gap-y-1 text-muted-foreground empty:hidden">
        {nextCheck && <span>{tr("next")} {nextCheck}</span>}
        {view.refreshDue && <span>{tr("syncPending")}</span>}
        {view.quotaPending && <span>{t("workBuddyCheckin.quotaPending")}</span>}
      </div>
      {mutation.isError && <p className="text-destructive" role="alert">{t("workBuddyCheckin.actionError")}</p>}
      {view.lastError && <p className="text-destructive" role="alert">{tr(view.lastError)} {retrying && when(view.retryAt)}</p>}
      {s.missing.length > 0 && <p className="text-amber-800 dark:text-amber-300">{tr("partial")} · {s.missing.map(tr).join(", ")}</p>}

      <ActivityCard {...card("tasks")} title={tr("tasks")} icon={ClipboardList} iconClass="bg-blue-500/10 text-blue-600 dark:text-blue-400"
        summary={!hasTasks ? unknown : <>
          {t("buddyOps.taskCount", { amount: s.tasks.length })} · {tr("energy")} {s.energy ?? "—"}
        </>}>
        {!first && view.agreementVersion && adoptionControl()}
        {s.tasks.length ? tasks(s.tasks) : <p className="text-muted-foreground">{tr("syncHint")}</p>}
        {!firstTaskActions && actions("tasks")}
      </ActivityCard>

      <ActivityCard {...card("travel")} title={tr("travel")} icon={Cat} iconClass="bg-amber-500/10 text-amber-700 dark:text-amber-400"
        summary={tripSummary()}>
        {adoptionSupported && adoption !== "adopted" && (
          <div className="space-y-1 border-b border-border pb-3">
            {adoptionControl()}
            {firstHint()}
            {legacyConfirmation && adoption !== "pending" && (adoption === "confirmationRequired" || view.policy.adoptionAgreementConfirmed) && (
              <div className="mt-2 space-y-1 rounded-md bg-muted/60 p-2.5">
                <label className="flex cursor-pointer items-start gap-2 font-medium">
                  <Checkbox className="mt-0.5" aria-label={tr("adoptionConfirmed")} checked={!!policy.adoptionAgreementConfirmed}
                    disabled={locked} onCheckedChange={(checked) => change({ adoptionAgreementConfirmed: checked === true })} />
                  {tr("adoptionConfirmed")}
                </label>
                <p className="text-muted-foreground">{tr("adoptionConfirmHint")}</p>
              </div>
            )}
          </div>
        )}
        {s.inactiveBuddy && firstHint()}
        {!adoptionSupported && s.buddy === false && !s.canAdopt && <p className="text-muted-foreground">{tr("adopt")}</p>}
        {s.limited && <p className="text-muted-foreground">{tr("limited")}</p>}
        {s.arrival != null && <p>{tr("arrival")} {when(s.arrival)}</p>}
        <label className="flex flex-wrap items-center justify-between gap-2">
          {tr("departAuto")}
          <select className="h-8 min-h-8 w-44 max-w-full rounded-md border border-border bg-background" value={policy.destination ?? ""} disabled={locked}
            onChange={(e) => change({ destination: Number(e.target.value) || null })}>
            <option value="">{tr("off")}</option>
            {policy.destination != null && !s.locations.some(([id]) => id === policy.destination) &&
              <option value={policy.destination}>{policy.destination} · {tr("unknown")}</option>}
            {s.locations.map(([id, label]) => <option key={id} value={id}>{label || id}</option>)}
          </select>
        </label>
        {toggle("collect")}
        {toggle("repeat")}
        {actions("travel")}
      </ActivityCard>

      <ActivityCard {...card("streak")} title={tr("streakTitle")} icon={CalendarDays} iconClass="bg-teal-500/10 text-teal-700 dark:text-teal-400"
        summary={!s.at || (s.streak == null && s.cards == null) ? unknown : <>
          {t("buddyOps.streakDays", { amount: s.streak ?? "—" })} · {tr("cards")} {s.cards ?? "—"}
        </>}>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="min-w-0 flex-1 basis-52 text-muted-foreground">{tr("streakHint")}</p>
          <Button type="button" size="sm" variant="outline" disabled={locked}
            onClick={() => change({ daily: !allStreak, makeup: !allStreak, tiers: allStreak ? [] : [...streakTiers] })}>
            {tr(allStreak ? "streakDisable" : "streakEnable")}
          </Button>
        </div>
        {toggle("daily")}
        {toggle("makeup")}
        {number("keepCards")}
        <div className="flex flex-wrap gap-x-4 gap-y-1 border-t border-border pt-2">
          {streakTiers.map((tier) => <div key={tier} className="flex items-center gap-2">
            {select("tiers", tier, tr("redeemAuto") + " " + tier)}
            <span className="text-muted-foreground">{tr(s.tiers.find(([name]) => name === tier)?.[1] ?? "unknown")}</span>
          </div>)}
        </div>
        {!s.cycle && <p className="text-muted-foreground">{tr("noCycle")}</p>}
        {s.tiers.some(([tier, state]) => state === "unlocked" && !s.independentTiers.includes(tier)) &&
          <p className="text-muted-foreground">{tr("noIndependence")}</p>}
        {s.days.some(([date, score]) => score === 0 && date === yesterday) && <p>{tr("missed")}</p>}
        {s.days.length > 0 && <div className="flex flex-wrap gap-1.5 tabular-nums">
          {s.days.map(([day, score]) => <span className="rounded-md bg-muted px-2 py-1" key={day}>{day} · {score}</span>)}
        </div>}
        {actions("streak")}
      </ActivityCard>

      <ActivityCard {...card("draw")} title={tr("draw")} icon={Ticket} iconClass="bg-violet-500/10 text-violet-600 dark:text-violet-400"
        summary={drawSummary(s.chances)}>
        <p className="text-muted-foreground">{tr("limitHint")}</p>
        <div className="grid gap-3 sm:grid-cols-2 sm:gap-x-8">
          {number("draws")}
          {number("keepChances")}
        </div>
        {actions("draw")}
      </ActivityCard>

      <ActivityCard {...card("event")} title={tr("event")} icon={Gift} iconClass="bg-rose-500/10 text-rose-600 dark:text-rose-400"
        summary={s.at && s.event ? <>{s.event} · {drawSummary(s.eventChances)}</> : noEvent}>
        {s.event ? <ActivitySwitch label={tr("enableEvent")} disabled={locked} checked={s.event === policy.event}
          onChange={(checked) => change({ event: checked ? s.event : null, eventTasks: [], eventDraws: 0 })} />
          : <p className="text-muted-foreground">{tr("syncHint")}</p>}
        {s.eventTasks.length > 0 && tasks(s.eventTasks, true)}
        {s.event && s.event === policy.event && <>
          <p className="text-muted-foreground">{tr("limitHint")}</p>
          <div className="grid gap-3 sm:grid-cols-2 sm:gap-x-8">
            {number("eventDraws")}
            {number("keepEventChances")}
          </div>
        </>}
        {actions("event")}
      </ActivityCard>

      {(draft || canClear) && <div className={cn("flex flex-wrap items-center justify-end gap-2",
        draft && "sticky bottom-0 z-10 border-t border-border bg-card py-2")}>
        {draft && (staleDraft || policy.makeup || policy.draws > 0 || policy.eventDraws > 0) &&
          <p className="mr-auto text-amber-800 dark:text-amber-300">{tr(staleDraft ? "changed" : "grantWarning")}</p>}
        {canClear && <Button type="button" size="sm" variant="ghost" disabled={locked} onClick={() => change({
          ...(adoptionSupported && { autoAdopt: false }),
          ...(legacyConfirmation && { adoptionAgreementConfirmed: false }),
          daily: false, makeup: false, accept: [], claim: [], collect: false, repeat: false, destination: null,
          eventTasks: [], tiers: [], draws: 0, eventDraws: 0, event: null,
        })}>{tr("disable")}</Button>}
        {draft && <>
          <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => setDraft(undefined)}>{tr("cancel")}</Button>
          <Button type="button" size="sm" disabled={locked} onClick={() => mutation.mutate({
            command: "auth_set_activity_policy", fields: draft,
          })}>{tr("save")}</Button>
        </>}
      </div>}
      {view.history.length > 0 && <details>
        <summary className="flex cursor-pointer list-none items-center gap-2 py-2 text-muted-foreground hover:text-foreground [&::-webkit-details-marker]:hidden">
          <History className="size-3.5" aria-hidden />
          {tr("history")} · {view.history.length}
        </summary>
        {view.history.map((op) => <p key={op.id} className="border-t border-border py-2 leading-5">
          {receiptTime.format(op.at)} · {tr(op.automatic ? "auto" : "manual")} · {title(op.action)} {op.target} · {tr(op.outcome)}
          {op.award && <> · {op.award.credit ?? "—"} credits {op.award.prize === "unknown" ? tr("unknown") : op.award.prize ?? ""}
            {op.award.balance != null && (op.action === "draw" || op.action === "eventDraw") && <> · {tr("receiptBalance")} {op.award.balance}</>}
            {op.award.prize && <span className="block">{tr("checkOfficial")}</span>}
            {(["energy", "cards", "chances"] as const).map((v) => op.award?.[v] != null && <span key={v}> · {tr(v)} {op.award[v]}</span>)}</>}
          {op.reason !== op.outcome && <> · {tr(op.reason)}</>}
        </p>)}
      </details>}
    </section>
  );
}
