import { useQueryClient } from "@tanstack/react-query";
import { BellRing, Loader2 } from "lucide-react";
import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import {
  Accordion,
  AccordionContent,
  AccordionItem,
  AccordionTrigger,
} from "@/components/ui/accordion";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { serviceAlertsKey, useServiceAlertsQuery } from "@/lib/query/serviceAlerts";
import { HttpResponseError } from "@/lib/runtime";
import {
  disableServiceAlerts,
  saveServiceAlerts,
  testServiceAlerts,
  type ServiceAlertChannelType,
  type ServiceAlertError,
  type ServiceAlertSettings as Settings,
} from "@/lib/server-legacy-api";
import { SERVICE_ALERTS_SETTINGS_SECTION } from "@/lib/serverView";
import { cn } from "@/lib/utils";

const CHANNELS: ServiceAlertChannelType[] = [
  "bark", "telegram", "feishu", "wecom", "dingtalk", "webhook",
];
const p = "settings.serviceAlerts.";

function shortTime(ms: number) {
  const date = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(date.getMonth() + 1)}/${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

/** Linkable as `?view=settings&section=service-alerts`, which also opens it. */
export function ServiceAlertSettings({ defaultOpen = false }: { defaultOpen?: boolean }) {
  const { t } = useTranslation();
  const id = useId();
  const client = useQueryClient();
  const query = useServiceAlertsQuery();
  const saved = query.data;
  const [replacing, setReplacing] = useState(false);
  const [type, setType] = useState<ServiceAlertChannelType>("bark");
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  const [chatId, setChatId] = useState("");
  const [quotaDraft, setQuotaDraft] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ ok: boolean; text: string } | null>(null);
  const channel = saved?.channel ?? null;
  const editing = !channel || replacing;
  const complete = type === "telegram" ? token.trim() && chatId.trim() : url.trim();

  const reason = (error: ServiceAlertError) =>
    t(`${p}errors.${error.code}`, error.code === "status" ? { status: error.status } : {});
  const store = (settings: Settings) => client.setQueryData(serviceAlertsKey, settings);

  const resetForm = () => {
    setReplacing(false);
    setUrl("");
    setToken("");
    setChatId("");
  };

  async function run(action: () => Promise<{ ok: boolean; text: string } | null>) {
    setBusy(true);
    setResult(null);
    try {
      setResult(await action());
    } catch (error) {
      const invalid = error instanceof HttpResponseError && error.code === "service_alert_address_invalid";
      setResult({
        ok: false,
        text: invalid
          ? t(`${p}errors.${type === "telegram" ? "telegram" : "address"}`)
          : error instanceof Error ? error.message : String(error),
      });
    } finally {
      setBusy(false);
    }
  }

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy || (editing && !complete)) return;
    void run(async () => {
      if (editing) {
        const notifyQuota = channel ? !!saved?.notifyQuota : quotaDraft;
        store(await saveServiceAlerts({
          channel: type === "telegram" ? { type, token, chatId } : { type, url },
          notifyQuota,
        }));
        resetForm();
      }
      const { error, settings } = await testServiceAlerts();
      store(settings);
      if (!error) return { ok: true, text: t(p + "sent") };
      return { ok: false, text: t(p + (editing ? "savedNotSent" : "notSent"), { reason: reason(error) }) };
    });
  };

  const failure = channel ? saved?.lastFailure : null;
  const summary = failure
    ? t(p + "lastFailed", { reason: reason(failure.error), time: shortTime(failure.atMs) })
    : channel
      ? t(p + "on", { channel: t(`${p}channels.${channel.type}`) })
      : t(p + "off");
  const field = (
    name: string,
    label: string,
    value: string,
    onChange: (value: string) => void,
    hint: string,
    first = false,
  ) => (
    <div className="space-y-1.5">
      <Label htmlFor={id + name}>{label}</Label>
      <Input
        id={id + name}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        aria-describedby={`${id}${name}-hint`}
        autoFocus={first && replacing}
        autoComplete="off"
        spellCheck={false}
        disabled={busy}
      />
      <p id={`${id}${name}-hint`} className="text-xs text-muted-foreground">
        {t(`${p}hints.${hint}`)}
      </p>
    </div>
  );

  return (
    <Accordion
      type="multiple"
      defaultValue={defaultOpen ? ["serviceAlerts"] : []}
      className="w-full"
    >
      <AccordionItem
        value="serviceAlerts"
        id={SERVICE_ALERTS_SETTINGS_SECTION}
        tabIndex={-1}
        className="scroll-mt-4 rounded-xl glass-card overflow-hidden outline-none"
      >
        <AccordionTrigger className="min-w-0 px-6 py-4 hover:no-underline hover:bg-muted/50 data-[state=open]:bg-muted/50">
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <BellRing className="h-5 w-5 shrink-0 text-amber-700 dark:text-amber-400" aria-hidden="true" />
            <div className="min-w-0 space-y-1 text-left">
              <h3 className="text-sm font-medium leading-none">{t(p + "title")}</h3>
              <p className={cn(
                "whitespace-normal [overflow-wrap:anywhere] text-xs font-normal",
                failure ? "text-red-700 dark:text-red-400" : "text-muted-foreground",
              )}>
                {summary}
              </p>
            </div>
          </div>
        </AccordionTrigger>
        <AccordionContent className="px-6 pb-6 pt-4 border-t border-border/50">
          {query.isPending ? (
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
              {t("common.loading")}
            </div>
          ) : !saved ? (
            <p role="alert" className="text-sm text-red-700 dark:text-red-400">{t(p + "loadFailed")}</p>
          ) : (
            <form className="space-y-5" onSubmit={submit}>
              {editing ? (
                <div className="max-w-xl space-y-4">
                  <div className="space-y-1.5">
                    <Label htmlFor={id + "type"}>{t(p + "sendTo")}</Label>
                    <Select
                      value={type}
                      disabled={busy}
                      onValueChange={(value) => {
                        setType(value as ServiceAlertChannelType);
                        setUrl("");
                        setResult(null);
                      }}
                    >
                      <SelectTrigger id={id + "type"}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {CHANNELS.map((item) => (
                          <SelectItem key={item} value={item}>
                            {t(`${p}channels.${item}`)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  {type === "telegram" ? (
                    <>
                      {field("token", t(p + "token"), token, setToken, type, true)}
                      {field("chat", t(p + "chatId"), chatId, setChatId, "chatId")}
                    </>
                  ) : field("url", t(p + "address"), url, setUrl, type, true)}
                </div>
              ) : (
                <p className="text-sm [overflow-wrap:anywhere]">
                  {t(`${p}channels.${channel.type}`)}
                  <span className="ml-2 text-muted-foreground">
                    {channel.host}{channel.tail && ` …${channel.tail}`}
                  </span>
                </p>
              )}
              <div className="flex items-center justify-between gap-4">
                <div className="space-y-1">
                  <Label htmlFor={id + "quota"}>{t(p + "quota")}</Label>
                  <p id={id + "quotaHint"} className="text-xs text-muted-foreground">{t(p + "quotaHint")}</p>
                </div>
                <Switch
                  id={id + "quota"}
                  aria-describedby={id + "quotaHint"}
                  checked={channel ? saved.notifyQuota : quotaDraft}
                  disabled={busy}
                  onCheckedChange={(notifyQuota) => {
                    if (!channel) setQuotaDraft(notifyQuota);
                    else void run(async () => {
                      store(await saveServiceAlerts({ notifyQuota }));
                      return null;
                    });
                  }}
                />
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <Button type="submit" size="sm" disabled={busy || (editing && !complete)}>
                  {busy && <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />}
                  {t(p + (editing ? "saveAndTest" : "test"))}
                </Button>
                {channel && (
                  <>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      disabled={busy}
                      onClick={() => {
                        setResult(null);
                        if (replacing) return resetForm();
                        setType(channel.type);
                        setReplacing(true);
                      }}
                    >
                      {replacing ? t("common.cancel") : t(p + "replace")}
                    </Button>
                    {!replacing && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={busy}
                        onClick={() => void run(async () => {
                          store(await disableServiceAlerts());
                          setQuotaDraft(false);
                          return null;
                        })}
                      >
                        {t(p + "disable")}
                      </Button>
                    )}
                  </>
                )}
                <p
                  role="status"
                  className={cn(
                    "min-w-0 text-xs [overflow-wrap:anywhere]",
                    result?.ok ? "text-emerald-700 dark:text-emerald-400" : "text-red-700 dark:text-red-400",
                  )}
                >
                  {result?.text}
                </p>
              </div>
            </form>
          )}
        </AccordionContent>
      </AccordionItem>
    </Accordion>
  );
}
