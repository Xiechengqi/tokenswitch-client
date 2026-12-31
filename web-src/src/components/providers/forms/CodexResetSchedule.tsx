import React from "react";
import { Timer } from "lucide-react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import {
  codexBankedResetApi as api,
  type CodexBankedResetTarget,
  type CodexResetPolicy,
} from "@/lib/api/codexBankedReset";

const prefix = "codexBankedReset.schedule.";

export function CodexResetSchedule({
  target,
  workspaceId,
}: {
  target: CodexBankedResetTarget;
  workspaceId?: string | null;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const queryKey = ["codex_reset_policy", target, workspaceId];
  const query = useQuery({
    queryKey,
    queryFn: async () => {
      const policy = await api.getPolicy(target);
      if (workspaceId && workspaceId !== policy.workspaceId) {
        throw new Error(t("codexBankedReset.workspaceChanged"));
      }
      return policy;
    },
    retry: false,
    refetchInterval: 30_000,
  });
  const last = query.data?.lastExecutionAtMs;
  const observed = React.useRef(last);
  React.useEffect(() => {
    if (observed.current !== undefined && last !== observed.current) {
      void client.invalidateQueries({ queryKey: ["codex_reset_operations", target] });
      void client.invalidateQueries({ queryKey: ["codex_banked_reset", "status", target.providerId] });
    }
    observed.current = last;
  }, [client, target, last]);
  const save = useMutation({
    mutationFn: ({ policy, enabled, minutes }: {
      policy: CodexResetPolicy;
      enabled: boolean;
      minutes: number;
    }) => api.setPolicy(target, policy, enabled ? "before_expiry" : "disabled", minutes),
    onSuccess: (policy) => {
      client.setQueryData(queryKey, policy);
      void client.invalidateQueries({ queryKey: ["codex_reset_policy"] });
      toast.success(t(prefix + "saved"));
    },
    onError: (error) => {
      toast.error(error.message);
      void query.refetch();
    },
  });

  if (query.error) return <p role="alert" className="text-sm text-destructive">{query.error.message}</p>;
  if (!query.data) return <p className="text-sm">{t("common.loading")}</p>;
  const policy = query.data;
  return (
    <ScheduleEditor
      key={policy.identity + "/" + policy.policyRevision + "/" + policy.mode}
      policy={policy}
      busy={save.isPending}
      onSave={(enabled, minutes) => save.mutate({ policy, enabled, minutes })}
    />
  );
}

function ScheduleEditor({ policy, busy, onSave }: {
  policy: CodexResetPolicy;
  busy: boolean;
  onSave: (enabled: boolean, minutes: number) => void;
}) {
  const { t, i18n } = useTranslation();
  const switchId = React.useId();
  const inputId = React.useId();
  const scheduled = policy.mode === "before_expiry";
  const inherited = policy.mode === "inherit_share" && policy.legacyShareEnabled;
  const [enabled, setEnabled] = React.useState(scheduled);
  const [lead, setLead] = React.useState(String(policy.leadMinutes));
  const [confirm, setConfirm] = React.useState(false);
  const minutes = Number(lead);
  const valid = Number.isInteger(minutes) && minutes >= 1 && minutes <= 10080;
  const changed = enabled !== scheduled || (enabled && minutes !== policy.leadMinutes);
  const format = (ms: number) => new Date(ms).toLocaleString(i18n.language, {
    dateStyle: "medium", timeStyle: "short",
  });
  const status = policy.lastStatus === "confirmed" || policy.lastStatus === "rejected"
    ? policy.lastStatus : "unknown";
  const commit = () => {
    setConfirm(false);
    onSave(enabled, enabled ? minutes : policy.leadMinutes);
  };

  return (
    <div className="min-w-0 space-y-2 rounded-md border border-border-default bg-background p-3">
      <div className="flex items-center justify-between gap-3">
        <Label htmlFor={switchId} className="flex items-center gap-2 leading-5">
          <Timer className="h-4 w-4 shrink-0 text-emerald-600" aria-hidden="true" />
          {t(prefix + "title")}
        </Label>
        <Switch id={switchId} disabled={busy} checked={enabled} onCheckedChange={setEnabled}
          aria-describedby={switchId + "-scope"} />
      </div>
      <p id={switchId + "-scope"} className="text-xs leading-5 text-muted-foreground">{t(prefix + "scope")}</p>
      {inherited && (
        <div className="rounded-md bg-muted p-2 text-xs">
          <p>{t(prefix + "legacy")}</p>
          {!enabled && (
            <Button type="button" size="sm" variant="outline" className="mt-2 h-auto max-w-full whitespace-normal" disabled={busy} onClick={commit}>
              {t(prefix + "disableAll")}
            </Button>
          )}
        </div>
      )}
      {(enabled || changed) && (
        <div className="flex flex-wrap items-center justify-between gap-2">
          {enabled && (
            <div className="flex flex-wrap items-center gap-2">
              <Label htmlFor={inputId} className="font-normal">{t(prefix + "lead")}</Label>
              <div className="flex items-center gap-2">
                <Input id={inputId} type="number" min={1} max={10080} step={1} className="h-8 w-24 tabular-nums"
                  disabled={busy} value={lead} aria-invalid={!valid}
                  aria-describedby={valid ? inputId + "-unit" : inputId + "-range"}
                  onChange={(event) => setLead(event.target.value)} />
                <span id={inputId + "-unit"} className="text-sm text-muted-foreground">{t(prefix + "minutes")}</span>
              </div>
            </div>
          )}
          {changed && (
            <Button type="button" size="sm" variant={enabled ? "default" : "outline"}
              className="ml-auto h-auto max-w-full whitespace-normal" disabled={busy || (enabled && !valid)}
              onClick={() => enabled ? setConfirm(true) : commit()}>
              {enabled ? t("common.save") : t(prefix + "disableAll")}
            </Button>
          )}
        </div>
      )}
      {enabled && !valid && (
        <p id={inputId + "-range"} role="alert" className="text-xs text-destructive">{t(prefix + "range")}</p>
      )}
      <div className="space-y-1 rounded-md bg-muted/60 px-2.5 py-2 text-xs leading-5 text-muted-foreground empty:hidden" aria-live="polite">
        {policy.needsReconcile && <p className="text-amber-700 dark:text-amber-400">{t("codexBankedReset.needsReconcile")}</p>}
        {scheduled && !policy.needsReconcile && (
          !policy.providerEnabled ? <p>{t(prefix + "paused")}</p> :
          policy.nextExecutionAtMs ? <p>{t(prefix + "next", { time: format(policy.nextExecutionAtMs) })}</p> :
          policy.nextCheckAtMs && <p>{t(prefix + "check", { time: format(policy.nextCheckAtMs) })}</p>
        )}
        {policy.quotaRefreshPending ? <p>{t(prefix + "quotaPending")}</p> :
          policy.retrying && scheduled && <p>{t(prefix + "retry")}</p>}
        {policy.lastExecutionAtMs && (
          <p>{t(prefix + "last", { time: format(policy.lastExecutionAtMs), result: t(prefix + status) })}</p>
        )}
      </div>
      <ConfirmDialog
        isOpen={confirm}
        title={t(prefix + "title")}
        message={t(prefix + "confirm", { minutes })}
        highlight={policy.workspaceId}
        confirmText={t("common.save")}
        cancelText={t("common.cancel")}
        confirmDisabled={busy || !valid}
        onConfirm={commit}
        onCancel={() => setConfirm(false)}
      />
    </div>
  );
}

