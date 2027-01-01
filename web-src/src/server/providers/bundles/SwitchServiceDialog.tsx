import { useEffect, useImperativeHandle, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import type { ServerNavigation } from "@/hooks/useServerNavigation";
import type { ManagedAuthAccount } from "@/lib/api/auth";
import type { ProviderBundleView } from "@/lib/api/providers";
import type { ShareRecord } from "@/lib/api/share";
import { managedAccountKeys } from "@/lib/query/accounts";
import { providerBundleKeys } from "@/lib/query/providerBundles";
import { shareKeys } from "@/lib/query/share";
import { usageKeys } from "@/lib/query/usage";
import { HttpResponseError, invokeCommand } from "@/lib/runtime";
import { familyById, type CoreProviderApp } from "@/server/providerRegistry";
import { accountPreflightIssue, isRetiredBundle, providerBundleDisplayTarget, savedManagedAccount } from "./bundleCard";
import { familyLabel } from "./familyCatalog";

type Service = ProviderBundleView;
type Version = { id: string; revision: number; shareId?: string; configRevision?: number };
type Pair = { from: Version; to: Version };
type Impact = {
  reconfirm?: boolean;
  people: number;
  recent: number;
  ownerUsed?: boolean;
  lost: { app: CoreProviderApp; people: number; ownerUsed?: boolean }[];
  models: string[];
};
type Review = { from: Impact; to?: Impact };
type Choice = { source: Service; target: Service; pair: Pair };

export function addressUsers(address?: ShareRecord) {
  return Object.values(address?.userGrants ?? {}).filter(g => g.active && g.role !== "owner").length;
}

function version(service: Service, address?: ShareRecord): Version {
  return { id: service.id, revision: service.revision, shareId: address?.id, configRevision: address?.configRevision };
}

function blocked(service: Service, address: ShareRecord | undefined, accounts: ManagedAuthAccount[]) {
  if (isRetiredBundle(service)) return "retired";
  if (!service.enabledApps.length) return "disabled";
  if (savedManagedAccount(service, accounts)?.requiresReauthorization || accountPreflightIssue(service, accounts)) return "login";
  const sale = address?.marketSale;
  if (address?.wholeRental || (sale && (sale.affectedBuyers || sale.daily.status !== "unlisted" || sale.token.status !== "unlisted")) ||
    Object.values(address?.userGrants ?? {}).some(g => g.active && g.role.startsWith("token_market"))) return "market";
  if (address && Object.values(address.bindings).some(id => id !== service.id)) return "mixed";
}

function serviceLabels(bundles: Service[], addresses: Map<string, ShareRecord | undefined>, accounts: ManagedAuthAccount[]) {
  const names = new Map<string, number>();
  const labels = new Map<string, number>();
  const candidates = new Map<string, string>();
  for (const service of bundles) {
    const target = providerBundleDisplayTarget(service, accounts);
    const detail = (target.kind !== "api_url" && target.value?.trim()) || addresses.get(service.id)?.subdomain;
    const label = detail ? service.name + " · " + detail : service.name;
    names.set(service.name, (names.get(service.name) ?? 0) + 1);
    labels.set(label, (labels.get(label) ?? 0) + 1);
    candidates.set(service.id, label);
  }
  return (service: Service) => {
    if (names.get(service.name) === 1) return service.name;
    const label = candidates.get(service.id) ?? service.name;
    const prefix = addresses.get(service.id)?.subdomain;
    return prefix && (labels.get(label) ?? 0) > 1 ? service.name + " · " + prefix : label;
  };
}

function AddressImpact({ service, impact, address }: { service: Service; impact: Impact; address?: string | null }) {
  const { t, i18n } = useTranslation();
  const appName = (app: CoreProviderApp) => t(`usage.appFilter.${app}`);
  const unused = impact.lost.filter(item => !item.people && !item.ownerUsed);
  return (
    <div className="space-y-1">
      <p className="font-medium">{service.name}{address && <> · <bdi>{address}</bdi></>}</p>
      <p>{t("switchService.people", { count: impact.people, recent: impact.recent })}</p>
      {impact.ownerUsed && <p>{t("switchService.ownerUsed")}</p>}
      {impact.lost.filter(item => item.people || item.ownerUsed).map(({ app, people }) => (
        <p key={app} className="font-medium text-destructive">
          {people ? t("switchService.lost", { app: appName(app), count: people })
            : t("switchService.onlyOwner", { app: appName(app) })}
        </p>
      ))}
      {!!unused.length && <p>{t("switchService.unusedApps", {
        apps: unused.map(({ app }) => appName(app)).join(i18n.language.startsWith("en") ? ", " : "、"),
      })}</p>}
      {impact.reconfirm && <p className="text-destructive">{t("switchService.reconfirm")}</p>}
      {!!impact.models.length && <p className="text-destructive">{t("switchService.models", { models: impact.models.join(", ") })}</p>}
    </div>
  );
}

function errorKey(error: unknown) {
  const code = error instanceof HttpResponseError ? error.code : "";
  return code?.match(/^switch_(changed|login|disabled|market|mixed|price|retired|apps|invalid|cycle|unverified)$/)?.[1] ?? "failed";
}

export function SwitchServiceDialog({ sourceId, bundles, addresses, troubled, accounts, navigation,
  loading, failed, add, editAccess, restoreFocus }: {
  sourceId: string;
  bundles: Service[];
  addresses: Map<string, ShareRecord | undefined>;
  troubled: Set<string>;
  accounts: ManagedAuthAccount[];
  navigation: ServerNavigation;
  loading: boolean;
  failed: boolean;
  add?: () => void;
  editAccess: (service: Service) => void;
  restoreFocus: () => void;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const [choice, setChoice] = useState<Choice>();
  const [review, setReview] = useState<Review>();
  const [error, setError] = useState<string>();
  const [done, setDone] = useState<Choice>();
  const [cycleTarget, setCycleTarget] = useState<Service>();
  const [canForce, setCanForce] = useState(false);
  const reselect = useRef<HTMLButtonElement>(null);
  const [saving, setSaving] = useState(false);
  const [busy, setBusy] = useState(0);
  const timer = useRef<number>();
  const generation = useRef(0);
  const { close, leaveRef } = navigation;
  const waiting = busy > 0;
  useEffect(() => {
    if (!waiting) return;
    const id = window.setTimeout(() => setCanForce(true), 10_000);
    return () => window.clearTimeout(id);
  }, [waiting]);
  useEffect(() => {
    if (choice) reselect.current?.focus();
  }, [choice]);
  const stop = () => {
    generation.current++;
    window.clearTimeout(timer.current);
    setBusy(0);
    setCanForce(false);
  };
  useEffect(() => () => { generation.current++; window.clearTimeout(timer.current); }, []);
  useImperativeHandle(leaveRef, () => leave => {
    if (!saving) leave();
  }, [saving]);

  const refresh = () => Promise.all([shareKeys.all, providerBundleKeys.all, managedAccountKeys.all, usageKeys.all, usageKeys.home]
    .map(queryKey => client.invalidateQueries({ queryKey })));
  const label = serviceLabels(bundles, addresses, accounts);
  const source = choice?.source ?? done?.source ?? bundles.find(b => b.id === sourceId);
  const makeChoice = (source: Service, target: Service): Choice => ({
    source, target, pair: { from: version(source, addresses.get(source.id)), to: version(target, addresses.get(target.id)) },
  });
  function showError(e: unknown, selected: Choice) {
    const key = errorKey(e);
    setError(key);
    if (key === "cycle") {
      const details = e instanceof HttpResponseError ? e.details as { side?: string } | undefined : undefined;
      setCycleTarget(details?.side === "to" ? selected.target : selected.source);
    }
  }

  async function preview(selected: Choice) {
    stop();
    const current = generation.current;
    setChoice(selected);
    setDone(undefined);
    setError(undefined);
    setReview(undefined);
    try {
      const info = await invokeCommand<Review>("preview_bundle_switch", selected.pair);
      if (!info?.from) throw new Error();
      if (current === generation.current) setReview(info);
    } catch (e) {
      if (current === generation.current) {
        showError(e, selected);
        if (errorKey(e) === "changed") void refresh();
      }
    }
  }

  async function apply(selected: Choice, force = false, deadline = Date.now() + 60_000) {
    if (Date.now() >= deadline) {
      setError("timeout");
      return;
    }
    window.clearTimeout(timer.current);
    const current = generation.current;
    setSaving(true);
    setError(undefined);
    try {
      const result = await invokeCommand<{ inFlight: number } | { ok: true; reverse: Pair }>(
        "apply_bundle_switch", force ? { ...selected.pair, force: true } : selected.pair,
      );
      if (current !== generation.current) return;
      if ("inFlight" in result) {
        setBusy(result.inFlight);
        timer.current = window.setTimeout(() => void apply(selected, false, deadline), Math.min(2000, deadline - Date.now()));
        return;
      }
      if (!result.ok || !result.reverse?.from?.shareId) throw new Error();
      setDone({ source: selected.target, target: selected.source, pair: result.reverse });
      setBusy(0);
      setChoice(undefined);
      setReview(undefined);
      void refresh();
    } catch (e) {
      if (current !== generation.current) return;
      setBusy(0);
      setCanForce(false);
      showError(e, selected);
      void refresh();
    } finally {
      if (current === generation.current) setSaving(false);
    }
  }

  const rows = bundles.filter(b => b.id !== source?.id).map(service => {
    const address = addresses.get(service.id);
    const reason = blocked(service, address, accounts);
    const users = addressUsers(address);
    const unhealthy = troubled.has(service.id);
    const rank = reason ? 4 : (unhealthy ? 2 : 0) + Number(users > 0);
    return { service, reason, users, unhealthy, rank };
  }).sort((a, b) => a.rank - b.rank);
  const addressFor = (side: Version) => Array.from(addresses.values()).find(address => address?.id === side.shareId)?.subdomain;
  const both = !!review?.to?.people;
  const sync = done && [done.source, done.target].map(b => addresses.get(b.id)?.routerSync?.status);
  return (
    <Dialog open onOpenChange={open => { if (!open && !saving) close(); }}>
      <DialogContent className="w-[calc(100%-1rem)] overflow-hidden rounded-xl [overflow-wrap:anywhere]"
        onCloseAutoFocus={event => { event.preventDefault(); restoreFocus(); }}>
        <DialogHeader className="relative space-y-1 px-5 py-4 pr-14 text-left">
          <DialogTitle>{t("switchService.title")}</DialogTitle>
          <DialogDescription>{t(choice ? "switchService.noChange" : "switchService.explain")}</DialogDescription>
          <Button variant="ghost" size="icon" className="absolute right-3 top-3" disabled={saving}
            aria-label={t("common.close")} onClick={close}><X className="size-4" /></Button>
        </DialogHeader>
        <div className="min-h-0 space-y-4 overflow-y-auto px-5 py-4 text-sm">
          {done ? (
            <div role="status" className="space-y-2">
              <p className="font-semibold">{t("switchService.done", { name: label(done.source) })}</p>
              <p>{sync?.includes("rejected") || sync?.includes("local_only") ? t("shareRecovery.unsynced") : (
                <>{sync?.includes("pending") && <span className="block">{t("bundleActions.sync")}</span>}{t("switchService.delay")}</>
              )}</p>
              <Button variant="outline" onClick={() => void preview(done)}>{t("switchService.undo")}</Button>
            </div>
          ) : failed ? (
            <div role="alert">{t("switchService.failed")} <Button variant="outline" onClick={() => void refresh()}>{t("common.retry")}</Button></div>
          ) : loading || !source ? t("common.loading") : choice ? (
            <>
              <div className="flex items-center justify-between gap-3">
                <p className="min-w-0 font-medium">{t("switchService.selected", { name: label(choice.target) })}</p>
                <Button ref={reselect} variant="outline" size="sm" className="shrink-0" disabled={saving || waiting}
                  onClick={() => {
                    stop();
                    setChoice(undefined);
                    setReview(undefined);
                    setError(undefined);
                    if (source.id !== sourceId) navigation.open({ dialog: { id: source.id, switching: true } }, true);
                  }}>{t("switchService.reselect")}</Button>
              </div>
              <div className="space-y-3" aria-live="polite">
                {review && <>
                  <AddressImpact service={source} impact={review.from} address={addressFor(choice.pair.from)} />
                  {review.to && (both ? <>
                    <AddressImpact service={choice.target} impact={review.to} address={addressFor(choice.pair.to)} />
                    <p className="font-semibold">{t("switchService.both", { name: label(choice.target), count: review.to.people, source: label(source) })}</p>
                  </> : <p>{t("switchService.unusedAddress", { name: label(choice.target) })}</p>)}
                </>}
                {!review && !error && t("common.loading")}
                {error && <p role="alert" className="text-destructive">{t(`switchService.${error}`)}</p>}
                {error === "cycle" && cycleTarget && (
                  <Button variant="outline" onClick={() => editAccess(cycleTarget)}>{t("providerBundle.editShare")}</Button>
                )}
              </div>
            </>
          ) : !addresses.get(source.id) ? t("switchService.changed") : (
            <>
              <p className="font-medium">{t("switchService.choose", { name: label(source) })}</p>
              <div className="space-y-2">
                {rows.map(({ service, reason, users, unhealthy }) => {
                  const family = familyById(service.familyId);
                  return (
                    <button key={service.id} type="button" aria-pressed={false}
                      className="block w-full rounded-lg border p-3 text-left hover:bg-accent disabled:cursor-not-allowed disabled:bg-muted disabled:text-muted-foreground"
                      disabled={!!reason} onClick={() => void preview(makeChoice(source, service))}>
                      <span className="block font-semibold">{label(service)}</span>
                      <span className="block">{family && familyLabel(family, t)} · {service.enabledApps.map(app => t(`usage.appFilter.${app}`)).join(" / ")}</span>
                      <span className={unhealthy ? "text-destructive" : ""}>
                        {reason ? t(`switchService.${reason}`) : t(unhealthy ? "switchService.unhealthy" : "switchService.healthy")}
                        {!!users && <> · {t("switchService.users", { count: users })}</>}
                      </span>
                    </button>
                  );
                })}
              </div>
              {!rows.some(row => !row.reason) && (
                <div className="space-y-2">
                  <p>{t("switchService.empty")}</p>
                  {add && <Button onClick={add}>{t("providers.addProvider")}</Button>}
                </div>
              )}
            </>
          )}
        </div>
        {choice && !failed && (
          <DialogFooter className="flex-col sm:flex-col sm:items-stretch">
            {waiting ? <>
              {error !== "timeout" && <p role="status" className="text-sm">{t("switchService.busy", { count: busy })}</p>}
              {canForce && <p className="text-sm text-destructive">{t("switchService.forceWarning", { count: busy })}</p>}
              <div className="flex flex-wrap justify-end gap-2">
                <Button variant="outline" disabled={saving} onClick={() => { stop(); setError(undefined); }}>{t("switchService.cancelWait")}</Button>
                {canForce && <Button variant="destructive" disabled={saving} onClick={() => void apply(choice, true)}>{t("switchService.force")}</Button>}
              </div>
            </>
              : error ? <Button variant="outline" onClick={() => void preview(makeChoice(
                bundles.find(b => b.id === choice.source.id) ?? choice.source,
                bundles.find(b => b.id === choice.target.id) ?? choice.target,
              ))}>{t("common.retry")}</Button>
              : <Button className="h-auto min-h-9 max-w-full whitespace-normal" disabled={saving || !review}
                onClick={() => void apply(choice)}>{t(both ? "switchService.swap" : "switchService.apply", { name: label(choice.target) })}</Button>}
          </DialogFooter>
        )}
      </DialogContent>
    </Dialog>
  );
}
