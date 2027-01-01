import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQueryClient } from "@tanstack/react-query";
import { ChevronDown, ChevronRight, MoreHorizontal } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { ExpiryPresets } from "@/components/providers/ShareUserGrantsEditor";
import { ShareTokenLimitField } from "@/components/providers/ShareTokenLimitField";
import { DEFAULT_USER_PARALLEL_LIMIT } from "@/components/providers/share-user-policy-batch";
import type { ServerNavigation } from "@/hooks/useServerNavigation";
import type { ShareRecord, ShareUserPolicy } from "@/lib/api/share";
import { previewSearch } from "@/lib/webSearchGrant";
import { useWorkspaceScope } from "@/lib/workspaceScope";
import { shareKeys } from "@/lib/query/share";
import { valueLimitLabel } from "@/lib/share-value-quota";
import type { ResolveShareService } from "@/server/providers/bundles/ProviderBundlesPage";
import { invitationsForPerson, InvitationMessage, waitingForInvitation } from "@/server/providers/bundles/ShareInvitation";
import { formatTokenAmount, isValidShareEmail, parseShareTokenLimit } from "@/utils/shareFormUtils";
import { formatShareExpiry } from "@/utils/shareUtils";
import { matchesPerson, updatePerson, type ChangeResult, type Person } from "./sharePeopleModel";

type Action = { kind: "assign" | "add" | "remove" | "removeAll" | "invite"; email: string; shares: ShareRecord[] };
type Request = { search?: Record<string, string>; email: string; shares: ShareRecord[]; policy: ShareUserPolicy | null };
type Batch = Request & { results: ChangeResult[]; busy: boolean };
type NameOf = (share: ShareRecord) => string;

function PersonRow({ person, resolveService, open, busy }: {
  person: Person; resolveService?: ResolveShareService; open: (action: Action) => void; busy: boolean;
}) {
  const { t, i18n } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [more, setMore] = useState(false);
  const { items, email, market, expiry, used } = person;
  const shares = items.map(item => item.share);
  const tokens = (value: number) => formatTokenAmount(value, i18n.language);
  const until = (value: number) => t("share.userLimit.until", { date: formatShareExpiry(value, i18n.language, true) });
  const status = (problems: string[]) => problems.map(key => t("share.people." + key)).join(" · ");
  const problems = items.filter(item => item.problems.length);
  return (
    <article className="min-w-0 rounded-xl border border-border-default bg-card p-3 text-sm [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <button type="button" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}
          className="flex min-w-0 flex-1 basis-72 items-start gap-2 rounded text-left">
          {expanded ? <ChevronDown className="mt-0.5 size-4 shrink-0" /> : <ChevronRight className="mt-0.5 size-4 shrink-0" />}
          <span className="min-w-0 space-y-1">
            <span className="block font-medium">{email}</span>
            <span className="block text-muted-foreground">
              {items.slice(0, 3).map(item => item.name).join(" · ")}
              {items.length > 3 && " · " + t("share.people.others", { count: items.length - 3 })}
            </span>
            <span className="block text-xs text-muted-foreground">
              {[used != null && t("share.people.used", { value: tokens(used) }), expiry != null && until(expiry)].filter(Boolean).join(" · ")}
            </span>
            {problems.length > 0 && <span className="block text-xs text-amber-800 dark:text-amber-200">
              {problems.map(item => item.name + " · " + status(item.problems)).join(" / ")}
            </span>}
          </span>
        </button>
        {!market && <div className="flex min-w-0 flex-wrap items-center gap-1" role="group" aria-label={email}>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => open({ kind: "add", email, shares: [] })}>
            {t("share.people.add")}
          </Button>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => open({ kind: "invite", email, shares })}>
            {t("share.invite.copy")}
          </Button>
          <Button size="sm" variant="ghost" aria-expanded={more} aria-label={t("bundleActions.more") + " · " + email}
            onClick={() => setMore(!more)}><MoreHorizontal className="size-4" /></Button>
          {more && <Button size="sm" variant="ghost" className="text-destructive" disabled={busy}
            onClick={() => open({ kind: "removeAll", email, shares })}>{t("share.people.removeAll")}</Button>}
        </div>}
      </div>
      {expanded && <div className="mt-3 divide-y border-t border-border-default">
        {items.map(({ name, share, grant, used, expiry, problems }) => {
          const edit = resolveService?.(share)?.onEdit;
          const usd = !grant.valueQuotaMalformed && grant.policy.valueQuota;
          const limit = grant.policy.tokenLimit;
          return (
            <div key={share.id} className="flex min-w-0 flex-wrap items-center justify-between gap-2 py-2">
              <div className="min-w-0 flex-1 basis-64">
                <p className="font-medium">{name}</p>
                <p className="text-xs text-muted-foreground">
                  {[!grant.valueQuotaMalformed && (usd ? valueLimitLabel(usd.limitUsdMicros)
                    : [used != null && tokens(used), limit != null ? tokens(limit) : t("share.unlimited")].filter(Boolean).join(" / ") + " Token"),
                    expiry != null && until(expiry), status(problems)].filter(Boolean).join(" · ")}
                </p>
              </div>
              {!market && <div role="group" aria-label={name} className="flex flex-wrap gap-1">
                {edit && <Button size="sm" variant="outline" disabled={busy} onClick={() => edit(email)}>{t("share.people.edit")}</Button>}
                <Button size="sm" variant="ghost" className="text-destructive" disabled={busy}
                  onClick={() => open({ kind: "remove", email, shares: [share] })}>{t("share.people.remove")}</Button>
              </div>}
            </div>
          );
        })}
      </div>}
    </article>
  );
}

function Assignment({ shares, fixed, nameOf, submit, resolveService }: {
  resolveService?: ResolveShareService;
  shares: ShareRecord[]; fixed: string; nameOf: NameOf; submit: (request: Request) => void;
}) {
  const { t } = useTranslation();
  const [input, setInput] = useState(fixed);
  const [checked, setChecked] = useState<string[]>([]);
  const [limit, setLimit] = useState("");
  const [expiry, setExpiry] = useState("");
  const email = input.trim().toLowerCase();
  const invalid = !isValidShareEmail(email) || email === "token@localhost" || email.length > 254
    ? "share.validation.invalidEmail"
    : shares.some(s => email === s.ownerEmail.trim().toLowerCase() || s.userGrants[email]?.role.startsWith("token_market"))
      ? "share.people.reserved" : undefined;
  const amount = parseShareTokenLimit(limit);
  const expiresAt = expiry ? Date.parse(expiry) : undefined;
  const expired = expiresAt != null && !(expiresAt > Date.now());
  const choices = shares.filter(share => !share.wholeRental);
  const unavailable = (share: ShareRecord) => {
    const grant = share.userGrants[email];
    return !!grant && !grant.active && (grant.valueQuotaMalformed || grant.policy.valueQuota || grant.pendingValueQuota);
  };
  const existing = (share: ShareRecord) => share.freeAccess || !!share.userGrants[email]?.active;
  const selected = choices.filter(s => !existing(s) && !unavailable(s) && checked.includes(s.id));
  const { role, commands } = useWorkspaceScope();
  const [allowSearch, setAllowSearch] = useState(false);
  const [support, setSupport] = useState<{ key: string; bundles: Record<string, string> }>();
  const candidates = !invalid && role !== "tenant" && (!commands || commands.has("save_provider_bundle_share"))
    ? selected.filter(s => s.grantCapabilityPolicy && resolveService?.(s)?.bundle.id) : [];
  const key = JSON.stringify([email, candidates.map(s => [s.id, s.configRevision])]);
  const bundles = support?.key === key ? support.bundles : undefined;
  useEffect(() => {
    if (!candidates.length) return;
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      const bundles: Record<string, string> = {};
      for (const share of candidates) {
        if (controller.signal.aborted) return;
        const row = await previewSearch(share, email, controller.signal).catch(() => undefined);
        const bundle = resolveService?.(share)?.bundle.id;
        if (row && bundle) bundles[share.id] = bundle;
      }
      if (!controller.signal.aborted) setSupport({ key, bundles });
    }, 180);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [key]);
  const canSearch = bundles && Object.keys(bundles).length > 0;
  return (
    <>
      <div className="min-h-0 space-y-4 overflow-y-auto p-4 text-sm">
        <div className="space-y-1">
          <label htmlFor="person-email">{t("share.userLimit.email")}</label>
          <Input id="person-email" type="email" value={input} readOnly={!!fixed} onChange={e => { setInput(e.target.value); setAllowSearch(false); }}
            aria-invalid={!!input && !!invalid} aria-describedby="person-email-error" />
          <p id="person-email-error" className="text-xs text-destructive">{input && invalid && t(invalid)}</p>
        </div>
        <fieldset className="min-w-0 space-y-2">
          <legend>{t("share.people.choose")}</legend>
          {!choices.length && <p className="text-muted-foreground">{t("share.people.none")}</p>}
          {choices.map((share, index) => {
            const id = "person-service-" + index;
            const disabled = existing(share) || !!unavailable(share);
            const picked = !disabled && checked.includes(share.id);
            return (
              <div key={share.id} className="flex items-start gap-2">
                <Checkbox id={id} className="mt-0.5" disabled={disabled} checked={picked}
                  onCheckedChange={on => setChecked(old => on ? [...old, share.id] : old.filter(key => key !== share.id))} />
                <label htmlFor={id} className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
                  <span className="min-w-0">{nameOf(share)}</span>
                  {disabled && <span className="text-muted-foreground">{t(existing(share) ? "share.people.already" : "share.people.check")}</span>}
                  {picked && share.ownerOnly && <span className="basis-full text-amber-800 dark:text-amber-200">{t("share.people.wait")}</span>}
                </label>
              </div>
            );
          })}
        </fieldset>
        {!!candidates.length && !bundles && <p role="status" className="text-xs text-muted-foreground">{t("common.loading")}</p>}
        {canSearch && <div className="flex items-center gap-2">
          <Checkbox id="person-search" checked={allowSearch} onCheckedChange={on => setAllowSearch(on === true)} />
          <label htmlFor="person-search">{t("share.people.allowSearch")}</label>
        </div>}
        <div className="space-y-2">
          <label htmlFor="person-limit">{t("share.tokenLimit")}</label>
          <ShareTokenLimitField id="person-limit" value={limit} onChange={setLimit} />
        </div>
        <div className="space-y-2">
          <label htmlFor="person-expiry">{t("share.expiration")}</label>
          <Input id="person-expiry" type="datetime-local" className="min-w-0" value={expiry}
            aria-invalid={expired} onChange={e => setExpiry(e.target.value)} />
          <ExpiryPresets id="person-presets" onChange={setExpiry} />
          <p className={expired ? "text-destructive" : "text-muted-foreground"}>{t(expired ? "share.people.future" : "share.userLimit.expiryHint")}</p>
        </div>
      </div>
      <DialogFooter>
        <Button disabled={!!invalid || expired || (allowSearch && !!candidates.length && !bundles) || !selected.length || amount === "invalid" || amount === "legacy"}
          onClick={() => submit({ email, search: allowSearch && canSearch ? bundles : undefined, shares: selected, policy: {
            tokenLimit: typeof amount === "number" ? amount : undefined, tokenPeriod: "lifetime",
            parallelLimit: DEFAULT_USER_PARALLEL_LIMIT, expiresAt,
          } })}>{t("common.save")}</Button>
      </DialogFooter>
    </>
  );
}

function Invitation({ shares, email, nameOf, copy }: {
  shares: ShareRecord[]; email: string; nameOf: NameOf; copy?: boolean;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const request = useRef<ReturnType<typeof invitationsForPerson>>();
  const [message, setMessage] = useState<Awaited<ReturnType<typeof invitationsForPerson>>>();
  const [timedOut, setTimedOut] = useState(false);
  const waiting = !message && !timedOut && shares.some(share => waitingForInvitation(share, email));
  useEffect(() => {
    if (!waiting) return;
    const timeout = window.setTimeout(() => setTimedOut(true), 60_000);
    const poll = window.setInterval(() => {
      if (document.visibilityState === "hidden") return;
      void client.refetchQueries({ queryKey: shareKeys.list(), exact: true }, { cancelRefetch: false });
    }, 2_000);
    return () => {
      window.clearInterval(poll);
      window.clearTimeout(timeout);
    };
  }, [client, waiting]);
  useEffect(() => {
    if (waiting) {
      request.current = undefined;
      return;
    }
    if (message) return;
    // A list refresh during link checks must not restart them or copy twice.
    let active = true;
    request.current ??= invitationsForPerson(shares, email, t, nameOf);
    void request.current.then(value => { if (active) setMessage(value); });
    return () => { active = false; };
  }, [shares, email, t, nameOf, waiting, message]);
  if (waiting) return <p role="status">{t("share.people.syncing")}</p>;
  if (!message) return <p role="status">{t("common.loading")}</p>;
  return (
    <div className="space-y-2">
      {message.text && <InvitationMessage email={email} text={message.text} copyOnOpen={copy} />}
      {message.problems.map((problem, i) => <p role="status" key={i} className="text-amber-800 dark:text-amber-200">{problem}</p>)}
    </div>
  );
}

export function SharePeople({ people, shares, resolveService, nameOf, search, setSearch, navigation }: {
  people: Person[]; shares: ShareRecord[]; resolveService?: ResolveShareService; nameOf: NameOf;
  search: string; setSearch: (value: string) => void; navigation: ServerNavigation;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [action, setAction] = useState<Action>();
  const [batch, setBatch] = useState<Batch>();
  // A stale list must not turn a multi-service invitation into a partial one.
  const invites = useMemo(() => {
    const targets = action?.kind === "invite" ? action.shares
      : batch?.policy && !batch.busy ? batch.results.filter(r => !r.problem).map(r => r.share) : [];
    // invalidateQueries can finish before the parent receives the refreshed list.
    const current = client.getQueryData<ShareRecord[]>(shareKeys.list()) ?? shares;
    return targets.map(share => current.find(s => s.id === share.id && s.configRevision >= share.configRevision)
      ?? { ...share, routerSync: { status: "pending" as const } });
  }, [action, batch, client, shares]);
  const running = useRef(false);
  const trigger = useRef<HTMLElement>();
  const assign = useRef<HTMLButtonElement>(null);
  const shown = navigation.page.popup === "sharePeople";
  const show = () => {
    trigger.current = document.activeElement as HTMLElement;
    navigation.open({ ...navigation.page, popup: "sharePeople" });
  };
  const open = (next: Action) => {
    if (running.current) return;
    setBatch(undefined);
    setAction(next);
    show();
  };
  const close = () => {
    if (navigation.framed) navigation.open({ ...navigation.page, popup: undefined }, true);
    else navigation.close();
  };

  async function submit(request: Request, previous: ChangeResult[] = []) {
    if (running.current) return;
    running.current = true;
    const { email, policy } = request;
    const results = previous.filter(result => !result.problem);
    setBatch({ ...request, results: [...results], busy: true });
    try {
      for (const share of request.shares) {
        if (results.some(result => result.share.id === share.id)) continue;
        const result = await updatePerson(share, email, policy, request.search?.[share.id]);
        results.push(result);
        setBatch({ ...request, results: [...results], busy: true });
        if (result.problem) continue;
        // A settings receipt lacks the list's market and connection annotations.
        // Publish the edited grant immediately, then refresh those annotations.
        const saved = result.share;
        client.setQueryData<ShareRecord[]>(shareKeys.list(), list => list?.map(row => {
          if (row.id !== saved.id || row.configRevision > saved.configRevision) return row;
          const userGrants = { ...row.userGrants };
          if (saved.userGrants[email]) userGrants[email] = saved.userGrants[email];
          else delete userGrants[email];
          return { ...row, userGrants, configRevision: saved.configRevision,
            routerSync: saved.routerSync ?? { status: "pending" as const } };
        }));
        void client.invalidateQueries({ queryKey: shareKeys.detail(share.id) });
      }
      await client.invalidateQueries({ queryKey: shareKeys.list() });
    } finally {
      running.current = false;
      setBatch({ ...request, results, busy: false });
    }
  }

  const visible = people.filter(p => matchesPerson(p, search));
  const busy = !!batch?.busy;
  const remove = action?.kind === "remove" || action?.kind === "removeAll";
  const invite = action?.kind === "invite";
  const failures = batch?.results.filter(r => r.problem).length ?? 0;
  const email = batch?.email || action?.email;
  return (
    <>
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        {(people.length > 8 || search) && (
          <Input className="min-w-0 flex-1 basis-52 sm:max-w-sm" type="search" value={search}
            aria-label={t("share.people.search")} placeholder={t("share.people.search")} onChange={e => setSearch(e.target.value)} />
        )}
        {!visible.length && <p className="text-sm text-muted-foreground">{t(search ? "share.people.noMatch" : "share.people.empty")}</p>}
        <Button ref={assign} size="sm" disabled={busy} onClick={() => open({ kind: "assign", email: "", shares: [] })}>
          {t("share.people.assign")}
        </Button>
        {!shown && batch && (busy || failures > 0) && <Button size="sm" variant="outline" onClick={show}>
          {busy ? t("share.people.progress", { done: batch.results.length, total: batch.shares.length })
            : t("share.people.failures", { count: failures })}
        </Button>}
      </div>
      {[false, true].map(market => {
        const rows = visible.filter(p => p.market === market);
        return rows.length > 0 && (
          <div key={String(market)} className="min-w-0 space-y-2">
            {market && <h3 className="text-sm font-medium">{t("share.people.market")}</h3>}
            {rows.map(p => <PersonRow key={p.email} person={p} open={open} busy={busy} resolveService={resolveService} />)}
          </div>
        );
      })}
      {shown && action && (
        <Dialog open onOpenChange={value => { if (!value) close(); }}>
          <DialogContent zIndex="nested" className="max-h-[90dvh] w-[calc(100%-1rem)] max-w-xl rounded-xl [overflow-wrap:anywhere]"
            onCloseAutoFocus={e => {
              e.preventDefault();
              (trigger.current?.isConnected ? trigger.current : assign.current)?.focus();
            }}>
            <DialogHeader className="p-4">
              <div className="flex items-center justify-between gap-2">
                <DialogTitle className="min-w-0 text-left">
                  {t(invite ? "share.invite.title" : "share.people." + action.kind)}
                </DialogTitle>
                <Button size="sm" variant="ghost" onClick={close}>{t("common.close")}</Button>
              </div>
              <DialogDescription className="text-left">
                {email && <span className="block font-medium text-foreground">{email}</span>}
                {!batch && t(remove ? "share.people.effect" : invite ? "share.invite.manual" : "share.people.separate")}
              </DialogDescription>
            </DialogHeader>
            {!batch && !remove && !invite ? (
              <Assignment resolveService={resolveService} shares={shares} fixed={action.email} nameOf={nameOf} submit={submit} />
            ) : (
              <>
                <div className="min-h-0 space-y-3 overflow-y-auto p-4 text-sm">
                  {batch ? (
                    <>
                      <p role="status">{t("share.people.progress", { done: batch.results.length, total: batch.shares.length })}</p>
                      {batch.results.map(({ share, problem }) => (
                        <p key={share.id} className={problem ? "text-destructive" : "text-foreground"}>
                          {nameOf(share)} · {t("share.people." + (problem ?? (remove ? "removed" : "saved")))}
                          {!problem && batch.search && !batch.search[share.id] && <> · {t("share.people.noSearch")}</>}
                        </p>
                      ))}
                      {!busy && invites.length > 0 && <Invitation shares={invites} nameOf={nameOf} email={batch.email} />}
                    </>
                  ) : invite ? <Invitation shares={invites} nameOf={nameOf} email={action.email} copy /> : (
                    action.shares.map(share => <p key={share.id}>
                      {share.freeAccess ? t("share.people.public", { name: nameOf(share) }) : nameOf(share)}
                    </p>)
                  )}
                </div>
                <DialogFooter className="flex-wrap p-4">
                  {remove && !batch ? (
                    <>
                      <Button variant="outline" onClick={close}>{t("common.cancel")}</Button>
                      <Button variant="destructive" onClick={() => submit({ ...action, policy: null })}>{t("share.people.confirm")}</Button>
                    </>
                  ) : !busy && (
                    <>
                      {batch && failures > 0 && <Button className="h-auto whitespace-normal" onClick={() => submit(batch, batch.results)}>
                        {t("share.people.retry")}
                      </Button>}
                      <Button variant="outline" onClick={close}>{t("common.done")}</Button>
                    </>
                  )}
                </DialogFooter>
              </>
            )}
          </DialogContent>
        </Dialog>
      )}
    </>
  );
}
