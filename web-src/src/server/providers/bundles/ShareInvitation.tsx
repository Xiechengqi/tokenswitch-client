import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import {
  Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import { shareApi, type ShareRecord } from "@/lib/api/share";
import { copyText } from "@/lib/clipboard";
import { canConnect, shareLink } from "@/lib/shareConnection";
import { publicConnectionStopped } from "@/utils/publicConnection";
import { getShareTunnelRuntimeStatus, isUnlimitedTokenLimit, shareLimitStatus } from "@/utils/shareUtils";
import type { ProviderBundleShareDraft } from "./bundleShare";

export type ShareInvitation = { share: ShareRecord; emails: string[] };

export function canInvite(share: ShareRecord, email: string) {
  const grant = share.userGrants?.[email];
  return !share.freeAccess && email !== share.ownerEmail.trim().toLowerCase() &&
    grant?.role === "shareto" && grant.active !== false && grant.manager !== "routerShareMarket" &&
    !grant.valueQuotaMalformed;
}

// Intersect the submitted additions with the receipt. A refresh or a policy
// edit must never turn somebody else's existing authorization into an invite.
export function newInvitations(draft: ProviderBundleShareDraft, share: ShareRecord) {
  const emails = Object.keys(draft.userGrants).filter(email => {
    const previous = draft.baseline?.userGrants[email];
    const next = draft.userGrants[email];
    return (!previous || previous.active === false) && next.active !== false &&
      next.role === "shareto" && next.manager !== "routerShareMarket" && canInvite(share, email);
  });
  return emails.length ? { share, emails } : undefined;
}

type Destination = { link: string; subdomain: string } | { problem: string };

async function destination(share: ShareRecord): Promise<Destination> {
  if (share.ownerOnly) return { problem: "share.invite.ownerOnly" };
  const { stopped } = shareLimitStatus(share);
  if (stopped) return { problem: "share.invite." + stopped };
  if (share.status === "paused") return { problem: "share.invite.paused" };
  if (!canConnect(share)) return { problem: "share.invite.unsynced" };
  try {
    const [client, tunnel, info] = await Promise.all([
      shareApi.getClientTunnelStatus(), shareApi.getTunnelStatus(share.id), shareApi.getConnectInfo(share.id),
    ]);
    if (publicConnectionStopped(client.tunnelStatus) || !client.info?.healthy) {
      return { problem: "share.invite.offline" };
    }
    if (getShareTunnelRuntimeStatus(share, tunnel.info) !== "running") {
      return { problem: "share.invite.shareOffline" };
    }
    if (info.shareId === share.id && info.subdomain === share.subdomain && info.snippets.length &&
        /^[a-z0-9-]+$/i.test(info.subdomain) && info.routerDomain && !/[\s/@?#\\]/.test(info.routerDomain)) {
      return { link: shareLink(info), subdomain: info.subdomain };
    }
  } catch {
    // Never include raw diagnostics or connection settings in a message.
  }
  return { problem: "share.invite.unavailable" };
}

function grantProblem(share: ShareRecord, email: string) {
  const grant = share.userGrants[email];
  if (grant.pendingValueQuota?.retainAccess === false) return "share.people.scheduled";
  if (grant.policy.expiresAt != null && grant.policy.expiresAt <= Date.now()) return "share.invite.userExpired";
  if (grant.policy.tokenLimit != null && !isUnlimitedTokenLimit(grant.policy.tokenLimit) && grant.usageQuota &&
      grant.usageQuota.effectiveTokensUsed >= grant.policy.tokenLimit) return "share.invite.userExhausted";
}

export function waitingForInvitation(share: ShareRecord, email: string) {
  const sync = share.routerSync;
  // A failed sync can also be pending while the Client retries it.
  return sync?.status === "pending" && !sync.code && !sync.message && !share.routerLastSyncError &&
    !share.ownerOnly && canInvite(share, email) && !grantProblem(share, email) &&
    canConnect({ ...share, routerSync: undefined });
}

function invitationText(t: TFunction, target: Destination, share: ShareRecord, email: string) {
  if ("problem" in target) return { problem: t(target.problem) };
  const problem = grantProblem(share, email);
  if (problem) return { problem: t(problem, { email }) };
  return { text: t("share.invite.message", { email, link: target.link, subdomain: target.subdomain }) };
}

async function copyInvitation(text: string, t: TFunction, onCopied: () => void) {
  try {
    await copyText(text);
    onCopied();
  } catch {
    toast.error(t("connection.copyFailed"));
  }
}

export async function copySavedInvitation(share: ShareRecord, email: string, t: TFunction) {
  const message = invitationText(t, await destination(share), share, email);
  if (message.text) await copyInvitation(message.text, t, () => toast.success(t("connection.copied")));
  else toast.warning(message.problem);
}

export async function invitationsForPerson(
  shares: ShareRecord[], email: string, t: TFunction, nameOf = (share: ShareRecord) => share.name,
) {
  const problems: string[] = [];
  const ready: { name: string; link: string; text: string }[] = [];
  for (const share of shares) {
    if (!canInvite(share, email)) {
      problems.push(nameOf(share) + " · " + t(share.freeAccess ? "share.freeAccess.public" : "share.invite.unavailable"));
      continue;
    }
    const problem = grantProblem(share, email);
    if (problem) {
      problems.push(nameOf(share) + " · " + t(problem, { email }));
      continue;
    }
    const target = await destination(share);
    const message = invitationText(t, target, share, email);
    if (message.text && "link" in target) {
      ready.push({ name: target.subdomain, link: target.link, text: message.text });
    } else {
      problems.push(nameOf(share) + " · " + message.problem);
    }
  }
  const text = ready.length > 1 ? t("share.people.message", {
    email, services: ready.map(item => item.name + " · " + item.link).join("\n"),
  }) : ready[0]?.text;
  return { text, problems };
}

export function InvitationMessage({ email, text, copyOnOpen }: { email: string; text: string; copyOnOpen?: boolean }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState<string>();
  useEffect(() => {
    if (copyOnOpen) void copyInvitation(text, t, () => setCopied(text));
  }, [copyOnOpen, text, t]);
  return (
    <section className="space-y-3 rounded-lg border border-border-default bg-muted/30 p-3">
      <p className="whitespace-pre-wrap select-text leading-relaxed">{text}</p>
      <div className="flex items-center justify-end gap-2">
        {copied === text && <span role="status" className="text-xs text-success">{t("connection.copied")}</span>}
        <Button size="sm" aria-label={t("share.invite.copy") + " · " + email}
          onClick={() => void copyInvitation(text, t, () => setCopied(text))}>
          {t("share.invite.copy")}
        </Button>
      </div>
    </section>
  );
}

export function ShareInvitationDialog({ invitation, close, restoreFocus }: {
  invitation: ShareInvitation;
  close: () => void;
  restoreFocus: () => void;
}) {
  const { t } = useTranslation();
  const { share, emails } = invitation;
  const [target, setTarget] = useState<Destination>();
  useEffect(() => {
    let active = true;
    void destination(share).then(result => { if (active) setTarget(result); });
    return () => { active = false; };
  }, [share]);

  const messages = target && !("problem" in target)
    ? emails.map(email => ({ email, ...invitationText(t, target, share, email) }))
    : [];
  const blocked = target && !messages.some(message => message.text);
  return (
    <Dialog open onOpenChange={open => { if (!open) close(); }}>
      <DialogContent className="w-[calc(100%-1rem)] max-w-xl rounded-xl" onCloseAutoFocus={event => {
        event.preventDefault();
        restoreFocus();
      }}>
        <DialogHeader>
          <DialogTitle>{t(blocked ? "share.invite.blocked" : "share.invite.title")}</DialogTitle>
          <DialogDescription>{t("share.invite.manual")}</DialogDescription>
        </DialogHeader>
        <div className="min-h-0 space-y-3 overflow-y-auto p-4 text-sm [overflow-wrap:anywhere] sm:px-6">
          {!target ? <p role="status">{t("common.loading")}</p> : "problem" in target ? (
            <p role="status" className="text-destructive">{t(target.problem)}</p>
          ) : messages.map(({ email, text, problem }) => text ? (
            <InvitationMessage key={email} email={email} text={text} />
          ) : (
            <p key={email} role="status" className="text-destructive">{problem}</p>
          ))}
        </div>
        <DialogFooter>
          <DialogClose asChild><Button variant="outline">{t("common.done")}</Button></DialogClose>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
